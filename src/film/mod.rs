//! **Mode film** : transforme des scènes RusteeGear en mini-série / dessin animé.
//!
//! Un épisode est un fichier JSON (`Episode`) : une suite de plans. Chaque plan charge un
//! décor (scène `.json` ou démo embarquée), place une caméra qui bouge, anime des objets
//! (pistes, clips squelettaux, rebonds de dessin animé), affiche des sous-titres et déclenche
//! des sons. Le [`Director`] joue l'épisode **image par image, hors temps réel** — le résultat
//! ne dépend donc pas de la vitesse de la machine —, applique le look « dessin animé »
//! (traits d'encre + aplats) et livre chaque image à un récepteur (`ffmpeg` dans le binaire
//! `film`). Pas de Play, pas de physique : la scène reste exactement ce que le plan a posé.
//!
//! Voir `docs/FILM.md` pour le format complet et un tutoriel.

pub mod audio;
pub mod fx;
pub mod model;

use std::path::{Path, PathBuf};

use glam::{EulerRot, Quat, Vec3};

use crate::app::AppState;
use crate::gfx::renderer::Renderer;
pub use model::*;

/// Courbe d'accélération appliquée à `t` ∈ [0, 1].
pub fn ease(e: Ease, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match e {
        Ease::Linear => t,
        Ease::In => t * t,
        Ease::Out => 1.0 - (1.0 - t) * (1.0 - t),
        Ease::InOut => t * t * (3.0 - 2.0 * t),
        // Easing « back » : dépasse d'environ 10 % puis revient.
        Ease::Spring => {
            const C1: f32 = 1.70158;
            const C3: f32 = C1 + 1.0;
            1.0 + C3 * (t - 1.0).powi(3) + C1 * (t - 1.0).powi(2)
        }
    }
}

/// Caméra complète (pose résolue).
#[derive(Debug, Clone, Copy)]
struct Cam {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
    fov: f32,
}

impl Cam {
    fn from_app(app: &AppState) -> Self {
        Self {
            target: app.camera.target,
            yaw: app.camera.yaw.to_degrees(),
            pitch: app.camera.pitch.to_degrees(),
            distance: app.camera.distance,
            fov: app.camera.fovy.to_degrees(),
        }
    }

    fn merged(self, p: &CamPose) -> Self {
        Self {
            target: p.target.map(Vec3::from).unwrap_or(self.target),
            yaw: p.yaw.unwrap_or(self.yaw),
            pitch: p.pitch.unwrap_or(self.pitch),
            distance: p.distance.unwrap_or(self.distance),
            fov: p.fov.unwrap_or(self.fov),
        }
    }

    fn lerp(a: Self, b: Self, t: f32) -> Self {
        Self {
            target: a.target.lerp(b.target, t),
            yaw: a.yaw + (b.yaw - a.yaw) * t,
            pitch: a.pitch + (b.pitch - a.pitch) * t,
            distance: a.distance + (b.distance - a.distance) * t,
            fov: a.fov + (b.fov - a.fov) * t,
        }
    }
}

/// Une piste prête à jouer : les objets visés et leur pose de départ.
struct TrackRt {
    spec: Track,
    end: f32,
    /// `(index d'objet, position, rotation, échelle)` au début du plan.
    objs: Vec<(usize, Vec3, Quat, Vec3)>,
}

/// État d'un plan en cours.
struct ShotRt {
    cam_from: Cam,
    cam_to: Cam,
    tracks: Vec<TrackRt>,
    look_at: Vec<usize>,
    /// AABB monde des décors fixes susceptibles de boucher la vue (anti-obstruction).
    occluders: Vec<(Vec3, Vec3)>,
    /// État de l'anti-obstruction (lacet de contournement, distance autorisée, dernier instant).
    avoid: std::cell::Cell<AvoidState>,
}

fn euler_quat(deg: [f32; 3]) -> Quat {
    Quat::from_euler(
        EulerRot::XYZ,
        deg[0].to_radians(),
        deg[1].to_radians(),
        deg[2].to_radians(),
    )
}

/// Objets visés par un nom ou un index ; erreur explicite s'il n'y en a aucun.
fn find_objects(
    app: &AppState,
    name: &Option<String>,
    prefix: &Option<String>,
    index: &Option<usize>,
    what: &str,
) -> Result<Vec<usize>, String> {
    if let Some(i) = index {
        return if *i < app.scene.objects.len() {
            Ok(vec![*i])
        } else {
            Err(format!(
                "{what} : index {i} hors limites ({} objets dans la scène)",
                app.scene.objects.len()
            ))
        };
    }
    if let Some(prefix) = prefix {
        let found: Vec<usize> = app
            .scene
            .objects
            .iter()
            .enumerate()
            .filter(|(_, o)| o.name.starts_with(prefix.as_str()))
            .map(|(i, _)| i)
            .collect();
        return if found.is_empty() {
            Err(format!(
                "{what} : aucun objet dont le nom commence par « {prefix} » (lister avec `film --dump`)"
            ))
        } else {
            Ok(found)
        };
    }
    let Some(name) = name else {
        return Err(format!("{what} : `obj` (nom), `prefix` ou `index` requis"));
    };
    let found: Vec<usize> = app
        .scene
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| &o.name == name)
        .map(|(i, _)| i)
        .collect();
    if found.is_empty() {
        Err(format!(
            "{what} : aucun objet nommé « {name} » dans la scène (lister avec `film --dump`)"
        ))
    } else {
        Ok(found)
    }
}

/// Point d'une ligne brisée à la fraction `u` de sa longueur, et sa direction.
fn polyline_at(points: &[[f32; 3]], u: f32) -> (Vec3, Vec3) {
    let pts: Vec<Vec3> = points.iter().map(|p| Vec3::from(*p)).collect();
    if pts.len() == 1 {
        return (pts[0], Vec3::ZERO);
    }
    let total: f32 = pts.windows(2).map(|w| w[0].distance(w[1])).sum();
    if total < 1e-6 {
        return (pts[0], Vec3::ZERO);
    }
    let mut left = u.clamp(0.0, 1.0) * total;
    for w in pts.windows(2) {
        let len = w[0].distance(w[1]);
        if left <= len || std::ptr::eq(w, pts.windows(2).last().unwrap()) {
            let f = if len > 1e-6 {
                (left / len).min(1.0)
            } else {
                0.0
            };
            return (w[0].lerp(w[1], f), (w[1] - w[0]).normalize_or_zero());
        }
        left -= len;
    }
    (*pts.last().unwrap(), Vec3::ZERO)
}

/// Pose (position, rotation, échelle) qu'une piste impose à un objet à l'instant `t` du plan.
/// Chaque canal est `None` si la piste ne le décrit pas.
fn eval_track(
    tr: &TrackRt,
    base: (Vec3, Quat, Vec3),
    t: f32,
) -> (Option<Vec3>, Option<Quat>, Option<Vec3>) {
    let (bpos, brot, bscale) = base;
    let span = (tr.end - tr.spec.start).max(1e-4);
    let u_lin = ((t - tr.spec.start) / span).clamp(0.0, 1.0);
    let u = ease(tr.spec.ease, u_lin);
    let s = &tr.spec;

    let mut dir = Vec3::ZERO;
    let mut pos = if !s.path.is_empty() {
        let (p, d) = polyline_at(&s.path, u);
        dir = d;
        Some(p)
    } else if s.from.pos.is_some() || s.to.pos.is_some() {
        let a = s.from.pos.map(Vec3::from).unwrap_or(bpos);
        let b = s.to.pos.map(Vec3::from).unwrap_or(a);
        dir = (b - a).normalize_or_zero();
        Some(a.lerp(b, u))
    } else {
        None
    };

    let mut rot = if s.from.rot.is_some() || s.to.rot.is_some() {
        let a = s.from.rot.map(euler_quat).unwrap_or(brot);
        let b = s.to.rot.map(euler_quat).unwrap_or(a);
        Some(a.slerp(b, u))
    } else {
        None
    };
    if s.face_motion && dir.with_y(0.0).length() > 1e-4 {
        let yaw = dir.x.atan2(dir.z) + s.yaw_offset.to_radians();
        rot = Some(Quat::from_rotation_y(yaw));
    }

    let mut scale = if s.from.scale.is_some() || s.to.scale.is_some() {
        let a = s.from.scale.map(|v| v.vec3()).unwrap_or(bscale);
        let b = s.to.scale.map(|v| v.vec3()).unwrap_or(a);
        Some(a.lerp(b, u))
    } else {
        None
    };

    if let Some(b) = &s.bounce {
        // `hop` vaut 1 à l'apogée et 0 au contact du sol.
        let hop = (std::f32::consts::PI * b.count * u_lin).sin().abs();
        let p = pos.unwrap_or(bpos);
        pos = Some(p + Vec3::Y * (b.height * hop));
        if b.squash > 0.0 {
            let k = 1.0 - hop;
            let sc = scale.unwrap_or(bscale);
            scale = Some(Vec3::new(
                sc.x * (1.0 + 0.5 * b.squash * k),
                sc.y * (1.0 - b.squash * k),
                sc.z * (1.0 + 0.5 * b.squash * k),
            ));
        }
    }
    (pos, rot, scale)
}

/// Distance (depuis `target`, vers `dir`) du premier décor qui bouche la vue, moins une
/// marge ; `None` si la voie est libre. Test rayon / boîte alignée sur les axes (slabs).
/// Une boîte qui contient déjà la cible est ignorée (acteur debout dans un pavillon).
fn occlusion_limit(boxes: &[(Vec3, Vec3)], target: Vec3, dir: Vec3, max_dist: f32) -> Option<f32> {
    let mut best: Option<f32> = None;
    for &(mn, mx) in boxes {
        if target.cmpge(mn).all() && target.cmple(mx).all() {
            continue;
        }
        let (mut t0, mut t1) = (0.0f32, max_dist);
        let mut hit = true;
        for axis in 0..3 {
            let (o, d) = (target[axis], dir[axis]);
            if d.abs() < 1e-6 {
                if o < mn[axis] || o > mx[axis] {
                    hit = false;
                    break;
                }
            } else {
                let (a, b) = ((mn[axis] - o) / d, (mx[axis] - o) / d);
                let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                t0 = t0.max(lo);
                t1 = t1.min(hi);
                if t0 > t1 {
                    hit = false;
                    break;
                }
            }
        }
        if hit {
            best = Some(best.map_or(t0, |b: f32| b.min(t0)));
        }
    }
    best.map(|d| (d - 0.35).max(0.0))
}

/// Demi-largeur (m) du « couloir » de vision : on teste le rayon central et deux rayons
/// parallèles décalés de chaque côté de la cible, pour ne pas laisser un décor cacher la moitié
/// d'un personnage parce que le seul rayon central passe à côté.
const VIEW_HALF_WIDTH: f32 = 0.45;

/// Comme `occlusion_limit`, mais sur un couloir de 3 rayons (le plus court l'emporte).
fn view_room(boxes: &[(Vec3, Vec3)], target: Vec3, dir: Vec3, max_dist: f32) -> Option<f32> {
    let side = dir.cross(Vec3::Y);
    let side = if side.length_squared() > 1e-6 {
        side.normalize() * VIEW_HALF_WIDTH
    } else {
        Vec3::X * VIEW_HALF_WIDTH
    };
    // Un décor qui contient la cible (acteur dans un pavillon) ne la cache pas.
    let boxes: Vec<(Vec3, Vec3)> = boxes
        .iter()
        .copied()
        .filter(|&(mn, mx)| !(target.cmpge(mn).all() && target.cmple(mx).all()))
        .collect();
    [Vec3::ZERO, side, -side]
        .into_iter()
        .filter_map(|o| occlusion_limit(&boxes, target + o, dir, max_dist))
        .reduce(f32::min)
}

/// Pas (degrés) de la recherche d'un lacet dégagé.
const AVOID_YAW_STEP: f32 = 12.0;
/// Vitesse maximale (°/s) à laquelle la caméra glisse d'un lacet de contournement à un autre.
const AVOID_ORBIT_SPEED: f32 = 45.0;
/// Vitesse (en fraction de la distance par seconde) à laquelle la caméra se réécarte après
/// s'être rapprochée d'un obstacle : pas de « claquement » vers l'arrière.
const AVOID_RELAX_PER_S: f32 = 1.5;

/// Mémoire de l'anti-obstruction d'un plan (la caméra a une inertie, pas de saccade).
#[derive(Debug, Clone, Copy)]
struct AvoidState {
    /// Décalage de lacet (degrés) actuellement appliqué.
    yaw_off: f32,
    /// Distance caméra–cible actuellement autorisée.
    dist_limit: f32,
    /// Plus grand instant déjà traité : le glissement est proportionnel au temps écoulé, donc
    /// indépendant du nombre de sous-images de flou de mouvement.
    last_t: f32,
}

impl AvoidState {
    const fn new() -> Self {
        Self {
            yaw_off: 0.0,
            dist_limit: f32::INFINITY,
            last_t: f32::NEG_INFINITY,
        }
    }
}

/// Réglages d'anti-obstruction d'un plan (`CamMove::min_distance` / `max_orbit`).
#[derive(Debug, Clone, Copy)]
struct AvoidParams {
    min_distance: f32,
    max_orbit: f32,
}

/// Contourne les décors qui bouchent la vue : renvoie `(lacet, distance)` corrigés.
///
/// 1. On cherche le plus petit décalage de lacet (0, ±12°, ±24°… jusqu'à `max_orbit`) dont la
///    ligne de vue cible→caméra est libre. La caméra y glisse à `AVOID_ORBIT_SPEED` ; si sa
///    position actuelle est elle-même bouchée, elle saute directement à la bonne.
/// 2. Si aucune direction n'est libre dans la limite `max_orbit`, la caméra revient au lacet
///    demandé et se rapproche de la cible (jamais en deçà de `min_distance`), puis se réécarte
///    doucement quand la voie se libère.
#[allow(clippy::too_many_arguments)]
fn avoid_obstacles(
    boxes: &[(Vec3, Vec3)],
    target: Vec3,
    yaw_deg: f32,
    pitch_deg: f32,
    distance: f32,
    p: &AvoidParams,
    st: &mut AvoidState,
    t: f32,
) -> (f32, f32) {
    let dt = if st.last_t.is_finite() {
        (t - st.last_t).max(0.0)
    } else {
        0.0
    };
    st.last_t = st.last_t.max(t);

    let pitch = pitch_deg.to_radians().clamp(-1.54, 1.54);
    let dir_at = |off: f32| {
        let yaw = (yaw_deg + off).to_radians();
        // Même formule que `OrbitCamera::eye`.
        Vec3::new(
            pitch.cos() * yaw.sin(),
            pitch.sin(),
            pitch.cos() * yaw.cos(),
        )
    };
    let room = |off: f32| view_room(boxes, target, dir_at(off), distance).unwrap_or(f32::INFINITY);
    let clear = |off: f32| room(off) >= distance;

    let steps = (p.max_orbit.clamp(0.0, 180.0) / AVOID_YAW_STEP).floor() as i32;
    let desired = (0..=steps)
        .flat_map(|k| {
            let o = k as f32 * AVOID_YAW_STEP;
            [o, -o]
        })
        .find(|&o| clear(o));
    let cur = st.yaw_off;
    st.yaw_off = match desired {
        Some(d) if clear(cur) => {
            let step = AVOID_ORBIT_SPEED * dt;
            let stepped = cur + (d - cur).clamp(-step, step);
            if clear(stepped) { stepped } else { cur }
        }
        Some(d) => d,
        None => 0.0,
    };

    let want = if desired.is_some() {
        distance
    } else {
        room(0.0).clamp(p.min_distance.min(distance), distance)
    };
    st.dist_limit = if want < st.dist_limit {
        want
    } else {
        (st.dist_limit + distance * AVOID_RELAX_PER_S * dt).min(want)
    };
    (yaw_deg + st.yaw_off, distance.min(st.dist_limit))
}

/// Joue un épisode : charge les décors, pose caméra et acteurs, rend chaque image.
pub struct Director {
    ep: Episode,
    base_dir: PathBuf,
    font: ab_glyph::FontArc,
}

impl Director {
    /// `base_dir` : dossier de l'épisode, essayé après le dossier courant pour les chemins de scènes.
    pub fn new(ep: Episode, base_dir: &Path) -> Result<Self, String> {
        let font = fx::load_font(ep.font.as_deref())?;
        Ok(Self {
            ep,
            base_dir: base_dir.to_path_buf(),
            font,
        })
    }

    pub fn episode(&self) -> &Episode {
        &self.ep
    }

    fn resolve(&self, path: &str) -> PathBuf {
        let direct = PathBuf::from(path);
        if direct.exists() {
            direct
        } else {
            let alt = self.base_dir.join(path);
            if alt.exists() { alt } else { direct }
        }
    }

    /// Prépare le plan `idx` : décor, retouches, pose de caméra de départ, pistes.
    fn begin_shot(&self, app: &mut AppState, idx: usize, shot: &Shot) -> Result<ShotRt, String> {
        let what = format!("plan {} « {} »", idx + 1, shot.name);
        if shot.card.is_none() {
            if shot.scene.is_some() || shot.demo.is_some() {
                app.stop_play();
                app.playing = false;
                if let Some(path) = &shot.scene {
                    let p = self.resolve(path);
                    app.load_from_blocking(&p.to_string_lossy())
                        .map_err(|e| format!("{what} : scène {} : {e}", p.display()))?;
                } else if let Some(demo) = &shot.demo
                    && !app.load_demo(demo)
                {
                    return Err(format!("{what} : démo inconnue « {demo} »"));
                }
                // Les glTF s'importent en tâche de fond : filmer avant la fin ferait
                // apparaître les personnages en plein plan.
                let t0 = std::time::Instant::now();
                while app.film_settle_imports() {
                    if t0.elapsed().as_secs() > 120 {
                        return Err(format!("{what} : import des modèles trop long (> 120 s)"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                app.playing = false;
                app.paused = false;
            }
            app.scene.camera_follow = false;
            app.camera.collision_distance = None;
            app.camera.ortho_height = 0.0;
            app.camera.snap = 0.0;
        }

        if let Some(s) = &shot.sky {
            let sky = &mut app.scene.sky;
            if let Some(v) = s.horizon {
                sky.horizon_color = v;
            }
            if let Some(v) = s.zenith {
                sky.zenith_color = v;
            }
            if let Some(v) = s.fog_color {
                sky.fog_color = v;
            }
            if let Some(v) = s.fog_density {
                sky.fog_density = v;
            }
            if let Some(v) = s.bloom {
                sky.bloom_intensity = v;
            }
            if let Some(v) = s.sun_glow {
                sky.sun_glow = v;
            }
        }
        if let Some(l) = &shot.light {
            let light = &mut app.scene.light;
            if let Some(v) = l.dir {
                light.dir = v;
            }
            if let Some(v) = l.color {
                light.color = v;
            }
            if let Some(v) = l.ambient {
                light.ambient = v;
            }
        }

        for (k, p) in shot.set.iter().enumerate() {
            let targets = find_objects(
                app,
                &p.obj,
                &p.prefix,
                &p.index,
                &format!("{what}, set[{k}]"),
            )?;
            for i in targets {
                let o = &mut app.scene.objects[i];
                if let Some(v) = p.pos {
                    o.transform.position = Vec3::from(v);
                }
                if let Some(v) = p.rot {
                    o.transform.rotation = euler_quat(v);
                }
                if let Some(v) = p.scale {
                    o.transform.scale = v.vec3();
                }
                if let Some(v) = p.color {
                    o.color = v;
                }
                if let Some(v) = p.visible {
                    o.visible = v;
                }
                if let Some(v) = p.opacity {
                    o.opacity = v.clamp(0.0, 1.0);
                }
                if let Some(v) = p.emissive {
                    o.emissive = v;
                }
                if let Some(clip) = &p.anim {
                    let a = o
                        .animation
                        .get_or_insert_with(crate::scene::AnimationState::default);
                    a.set_clip(clip.clone());
                    // Pas de fondu depuis l'ancien clip : le plan commence sur la bonne pose.
                    a.blend = 1.0;
                    a.prev_clip.clear();
                    a.time = 0.0;
                }
                if let Some(v) = p.anim_speed
                    && let Some(a) = o.animation.as_mut()
                {
                    a.speed = v;
                }
            }
        }

        for (k, req) in shot.requests.iter().enumerate() {
            // Déjà vérifié par `Episode::validate` ; redoublé ici car un `Episode` peut aussi
            // être construit sans passer par le chargement JSON.
            model::check_request(req).map_err(|e| format!("{what}, requests[{k}] : {e}"))?;
            crate::pilot::run_request(req, app, None)
                .map_err(|e| format!("{what}, requests[{k}] : {e}"))?;
        }

        // Une requête (`object import`…) peut lancer de nouveaux imports : on les attend aussi.
        let t0 = std::time::Instant::now();
        while app.film_settle_imports() {
            if t0.elapsed().as_secs() > 120 {
                return Err(format!("{what} : import des modèles trop long (> 120 s)"));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let look_at = match &shot.look_at {
            Some(name) => find_objects(
                app,
                &Some(name.clone()),
                &None,
                &None,
                &format!("{what}, look_at"),
            )?,
            None => Vec::new(),
        };

        let mut tracks = Vec::new();
        for (k, spec) in shot.tracks.iter().enumerate() {
            let targets = find_objects(
                app,
                &spec.obj,
                &spec.prefix,
                &spec.index,
                &format!("{what}, tracks[{k}]"),
            )?;
            let objs = targets
                .into_iter()
                .map(|i| {
                    let t = &app.scene.objects[i].transform;
                    (i, t.position, t.rotation, t.scale)
                })
                .collect();
            tracks.push(TrackRt {
                end: spec.end.unwrap_or(shot.duration),
                spec: spec.clone(),
                objs,
            });
        }

        let start = Cam::from_app(app);
        let (cam_from, cam_to) = match &shot.camera {
            Some(c) => {
                let a = start.merged(&c.from);
                let b = c.to.as_ref().map(|p| a.merged(p)).unwrap_or(a);
                (a, b)
            }
            None => (start, start),
        };
        // Décors fixes qui peuvent boucher la vue : on écarte les acteurs (pistes, cible
        // visée), les objets invisibles, le sol/terrain et tout ce qui est trop petit ou
        // trop plat pour cacher quelqu'un.
        let mut actors: std::collections::HashSet<usize> = look_at.iter().copied().collect();
        for t in &tracks {
            actors.extend(t.objs.iter().map(|o| o.0));
        }
        let occluders = app
            .scene
            .objects
            .iter()
            .enumerate()
            .filter(|(i, o)| {
                o.visible
                    && !actors.contains(i)
                    && !matches!(
                        o.mesh,
                        crate::scene::MeshKind::Terrain
                            | crate::scene::MeshKind::Plane
                            | crate::scene::MeshKind::Billboard
                    )
            })
            .map(|(_, o)| app.scene.world_aabb(o))
            .filter(|(mn, mx)| {
                let d = *mx - *mn;
                d.max_element() >= 0.8 && d.y >= 0.6 && mx.y >= 0.8 && d.is_finite()
            })
            .map(|(mn, mx)| (mn + Vec3::splat(0.12), mx - Vec3::splat(0.12)))
            .collect();
        Ok(ShotRt {
            cam_from,
            cam_to,
            tracks,
            look_at,
            occluders,
            avoid: std::cell::Cell::new(AvoidState::new()),
        })
    }

    /// Place caméra et acteurs à l'instant `t` du plan.
    fn pose(&self, app: &mut AppState, rt: &ShotRt, shot: &Shot, t: f32) {
        self.pose_at(app, rt, shot, t, t);
    }

    /// Comme [`Self::pose`], mais acteurs à `t_obj` et caméra à `t_cam` : le flou de
    /// mouvement ne doit venir que de la caméra, jamais brouiller les personnages.
    fn pose_at(&self, app: &mut AppState, rt: &ShotRt, shot: &Shot, t_obj: f32, t_cam: f32) {
        let t = t_cam;
        for tr in &rt.tracks {
            for &(i, bp, br, bs) in &tr.objs {
                let (p, r, s) = eval_track(tr, (bp, br, bs), t_obj);
                let o = &mut app.scene.objects[i];
                if let Some(p) = p {
                    o.transform.position = p;
                }
                if let Some(r) = r {
                    o.transform.rotation = r;
                }
                if let Some(s) = s {
                    o.transform.scale = s;
                }
            }
        }
        let cm = shot.camera.as_ref();
        let u = ease(
            cm.map(|c| c.ease).unwrap_or_default(),
            (t / shot.duration).clamp(0.0, 1.0),
        );
        let mut cam = Cam::lerp(rt.cam_from, rt.cam_to, u);
        if let Some(c) = cm {
            cam.yaw += c.orbit * u;
        }
        if let Some(&i) = rt.look_at.first() {
            cam.target = app.scene.objects[i].transform.position + Vec3::from(shot.look_offset);
        }
        if let Some(c) = cm
            && c.shake > 0.0
        {
            // Bruit déterministe (somme de sinus incommensurables) : deux rendus donnent le même film.
            let n = |f: f32, ph: f32| (t * f + ph).sin() + 0.5 * (t * f * 2.3 + ph * 1.7).sin();
            cam.target += Vec3::new(n(47.0, 0.0), n(53.0, 1.3), n(41.0, 2.1)) * c.shake * 0.5;
        }
        if let Some(c) = cm
            && c.avoid
        {
            let params = AvoidParams {
                min_distance: c.min_distance,
                max_orbit: c.max_orbit,
            };
            let mut st = rt.avoid.get();
            if t_cam > t_obj {
                // Sous-image de flou de mouvement : le contournement reste **figé** à la valeur
                // décidée pour l'instant de l'image, pour ne brouiller que le vrai mouvement de
                // caméra (pas un changement de côté qui donnerait une double exposition).
                cam.yaw += st.yaw_off;
                cam.distance = cam.distance.min(st.dist_limit);
            } else {
                (cam.yaw, cam.distance) = avoid_obstacles(
                    &rt.occluders,
                    cam.target,
                    cam.yaw,
                    cam.pitch,
                    cam.distance,
                    &params,
                    &mut st,
                    t,
                );
                rt.avoid.set(st);
            }
        }
        app.camera.target = cam.target;
        app.camera.yaw = cam.yaw.to_radians();
        app.camera.pitch = cam.pitch.to_radians();
        app.camera.distance = cam.distance.max(0.1);
        app.camera.fovy = cam.fov.clamp(5.0, 150.0).to_radians();
    }

    /// Image finale (RGBA, `width × height`) du plan à l'instant `t` : rendu 3D ou carton,
    /// look dessin animé, sous-titres, fondus. Pose la scène, rend, **et fait avancer les
    /// animations d'une image** (1/fps) : l'appelant ne le refait pas.
    ///
    /// Flou de mouvement : `motion_samples` sous-images, réparties sur la fraction `shutter`
    /// de l'intervalle d'image, sont rendues puis moyennées avant le look.
    fn compose(
        &self,
        app: &mut AppState,
        renderer: &mut Renderer,
        rt: &ShotRt,
        shot: &Shot,
        card: Option<&[u8]>,
        t: f32,
    ) -> Vec<u8> {
        let (w, h) = (self.ep.width as usize, self.ep.height as usize);
        let dt = 1.0 / self.ep.fps as f32;
        let mut img = match card {
            Some(c) => c.to_vec(),
            None => {
                let ss = self.ep.supersample as usize;
                let (bw, bh) = ((w * ss) as u32, (h * ss) as u32);
                let n = self.ep.motion_samples.max(1) as usize;
                let open = self.ep.shutter.clamp(0.0, 1.0) * dt;
                let offset = |s: usize| {
                    if n == 1 {
                        0.0
                    } else {
                        open * s as f32 / (n - 1) as f32
                    }
                };
                let mut acc: Vec<u32> = Vec::new();
                let mut last = Vec::new();
                for s in 0..n {
                    self.pose_at(app, rt, shot, t, t + offset(s));
                    last = renderer.render_scene_headless(app, bw, bh);
                    if n > 1 {
                        if acc.is_empty() {
                            acc = vec![0; last.len()];
                        }
                        for (a, v) in acc.iter_mut().zip(&last) {
                            *a += *v as u32;
                        }
                    }
                }
                // Personnages et animations restent **nets** : seul le déplacement de la
                // caméra est brouillé, les animations avancent d'une image entière après.
                app.film_advance_animations(dt);
                let big = if n > 1 {
                    acc.iter()
                        .map(|a| ((*a + n as u32 / 2) / n as u32) as u8)
                        .collect()
                } else {
                    last
                };
                let mut small = fx::downscale(&big, w, h, ss);
                fx::apply_look(&mut small, w, h, &self.ep.look);
                small
            }
        };
        if card.is_some() {
            app.film_advance_animations(dt);
        }
        for c in &shot.captions {
            let end = c.end.unwrap_or(shot.duration);
            if t >= c.start && t < end {
                let a = ((t - c.start) / 0.12)
                    .min(1.0)
                    .min((end - t) / 0.12)
                    .clamp(0.0, 1.0);
                fx::draw_caption(
                    &mut img,
                    w,
                    h,
                    &self.font,
                    &c.speaker,
                    c.speaker_color,
                    &c.text,
                    a,
                );
            }
        }
        let mut k = 1.0f32;
        if shot.fade_in > 0.0 {
            k = k.min(t / shot.fade_in);
        }
        if shot.fade_out > 0.0 {
            k = k.min((shot.duration - t) / shot.fade_out);
        }
        fx::apply_fade(&mut img, k);
        img
    }

    /// Premier plan à rejouer pour que le plan `idx` ait son décor : un plan sans `scene`,
    /// `demo` ni `card` hérite de l'état du précédent.
    fn continuity_root(&self, idx: usize) -> usize {
        let mut start = idx;
        while start > 0 {
            let s = &self.ep.shots[start];
            if s.scene.is_some() || s.demo.is_some() || s.card.is_some() {
                break;
            }
            start -= 1;
        }
        start
    }

    /// Joue l'épisode (ou seulement le plan `only_shot`, en rejouant sans les rendre les plans
    /// de continuité qui le précèdent) et livre chaque image rendue à `sink`
    /// (numéro d'image dans la sélection, pixels RGBA `width × height`).
    /// Renvoie le nombre d'images livrées.
    pub fn render(
        &self,
        app: &mut AppState,
        renderer: &mut Renderer,
        only_shot: Option<usize>,
        mut sink: impl FnMut(u32, &[u8]) -> Result<(), String>,
    ) -> Result<u32, String> {
        let last = self.ep.shots.len() - 1;
        let (first, last) = match only_shot {
            None => (0, last),
            Some(s) if s <= last => (self.continuity_root(s), s),
            Some(s) => {
                return Err(format!("plan {} inexistant ({} plans)", s + 1, last + 1));
            }
        };
        let mut delivered = 0u32;
        for idx in first..=last {
            let rendering = only_shot.is_none_or(|s| s == idx);
            let shot = &self.ep.shots[idx];
            self.play_shot(app, renderer, idx, shot, |_, t, frame_fn| {
                if rendering {
                    let img = frame_fn(t);
                    sink(delivered, &img)?;
                    delivered += 1;
                }
                Ok(true)
            })?;
        }
        Ok(delivered)
    }

    /// Une image fixe : plan `idx`, instant `seconds`.
    pub fn still(
        &self,
        app: &mut AppState,
        renderer: &mut Renderer,
        idx: usize,
        seconds: f32,
    ) -> Result<Vec<u8>, String> {
        let shot = self.ep.shots.get(idx).ok_or_else(|| {
            format!(
                "plan {} inexistant ({} plans)",
                idx + 1,
                self.ep.shots.len()
            )
        })?;
        for i in self.continuity_root(idx)..idx {
            self.play_shot(app, renderer, i, &self.ep.shots[i], |_, _, _| Ok(true))?;
        }
        let mut out: Option<Vec<u8>> = None;
        let target = seconds.clamp(0.0, shot.duration);
        self.play_shot(app, renderer, idx, shot, |_, t, frame_fn| {
            if t + 0.5 / self.ep.fps as f32 >= target {
                out = Some(frame_fn(t));
                return Ok(false);
            }
            Ok(true)
        })?;
        out.ok_or_else(|| "aucune image produite".to_string())
    }

    /// Boucle d'un plan. `on_frame(numéro, t, rendre)` décide s'il faut rendre l'image
    /// (`rendre(t)` produit les pixels) et s'il faut continuer (`Ok(false)` = arrêt).
    fn play_shot<F>(
        &self,
        app: &mut AppState,
        renderer: &mut Renderer,
        idx: usize,
        shot: &Shot,
        mut on_frame: F,
    ) -> Result<(), String>
    where
        F: FnMut(u32, f32, &mut dyn FnMut(f32) -> Vec<u8>) -> Result<bool, String>,
    {
        let rt = self.begin_shot(app, idx, shot)?;
        let (w, h) = (self.ep.width as usize, self.ep.height as usize);
        let card_img = shot
            .card
            .as_ref()
            .map(|c| fx::render_card(w, h, &self.font, c));
        let n = self.ep.shot_frames(shot);
        let dt = 1.0 / self.ep.fps as f32;
        for i in 0..n {
            let t = i as f32 * dt;
            let rendered = std::cell::Cell::new(false);
            {
                let mut render = |tt: f32| {
                    rendered.set(true);
                    self.compose(app, renderer, &rt, shot, card_img.as_deref(), tt)
                };
                if !on_frame(i, t, &mut render)? {
                    return Ok(());
                }
            }
            if !rendered.get() {
                // Image non demandée (plans de continuité rejoués) : on garde simplement
                // la scène et les animations dans l'état qu'elles auraient eu.
                self.pose(app, &rt, shot, t);
                app.film_advance_animations(dt);
            }
        }
        Ok(())
    }
}

/// Liste lisible des objets d'une scène (index, nom, position, clips) pour écrire un épisode.
pub fn describe_scene(app: &AppState, filter: Option<&str>) -> String {
    let mut out = String::new();
    let f = filter.map(str::to_lowercase);
    for (i, o) in app.scene.objects.iter().enumerate() {
        if let Some(f) = &f
            && !o.name.to_lowercase().contains(f)
        {
            continue;
        }
        let clips: Vec<&str> = match o.mesh {
            crate::scene::MeshKind::Imported(m) => app
                .scene
                .imported
                .get(m as usize)
                .map(|im| im.clips.iter().map(|c| c.name.as_str()).collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let p = o.transform.position;
        out.push_str(&format!(
            "#{i:<4} {:<28} pos=({:.1}, {:.1}, {:.1}){}\n",
            o.name,
            p.x,
            p.y,
            p.z,
            if clips.is_empty() {
                String::new()
            } else {
                format!("  clips={clips:?}")
            }
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt(spec: Track, end: f32) -> TrackRt {
        TrackRt {
            spec,
            end,
            objs: Vec::new(),
        }
    }

    fn track(json: &str) -> Track {
        serde_json::from_str(json).unwrap()
    }

    const BASE: (Vec3, Quat, Vec3) = (Vec3::new(1.0, 2.0, 3.0), Quat::IDENTITY, Vec3::ONE);

    #[test]
    fn easings_are_pinned_at_both_ends_and_monotone_where_expected() {
        for e in [Ease::Linear, Ease::In, Ease::Out, Ease::InOut, Ease::Spring] {
            assert!(ease(e, 0.0).abs() < 1e-5, "{e:?} démarre à 0");
            assert!((ease(e, 1.0) - 1.0).abs() < 1e-5, "{e:?} finit à 1");
        }
        assert!(ease(Ease::In, 0.5) < 0.5 && ease(Ease::Out, 0.5) > 0.5);
        assert!(
            (0..=100).any(|i| ease(Ease::Spring, i as f32 / 100.0) > 1.02),
            "le ressort dépasse sa cible"
        );
    }

    #[test]
    fn a_track_holds_its_start_pose_before_and_its_end_pose_after() {
        let tr = rt(
            track(
                r#"{"obj":"a","start":1,"end":3,"ease":"linear","from":{"pos":[0,0,0]},"to":{"pos":[10,0,0]}}"#,
            ),
            3.0,
        );
        assert_eq!(eval_track(&tr, BASE, 0.0).0.unwrap(), Vec3::ZERO);
        assert_eq!(
            eval_track(&tr, BASE, 2.0).0.unwrap(),
            Vec3::new(5.0, 0.0, 0.0)
        );
        assert_eq!(
            eval_track(&tr, BASE, 9.0).0.unwrap(),
            Vec3::new(10.0, 0.0, 0.0)
        );
        assert!(
            eval_track(&tr, BASE, 2.0).1.is_none(),
            "pas de canal rotation"
        );
    }

    #[test]
    fn missing_from_falls_back_on_the_object_pose() {
        let tr = rt(
            track(r#"{"obj":"a","ease":"linear","to":{"pos":[5,2,3]}}"#),
            1.0,
        );
        assert_eq!(eval_track(&tr, BASE, 0.0).0.unwrap(), BASE.0);
        assert_eq!(
            eval_track(&tr, BASE, 1.0).0.unwrap(),
            Vec3::new(5.0, 2.0, 3.0)
        );
    }

    #[test]
    fn a_path_moves_at_constant_speed_and_faces_the_motion() {
        let tr = rt(
            track(
                r#"{"obj":"a","ease":"linear","path":[[0,0,0],[0,0,4],[4,0,4]],"face_motion":true}"#,
            ),
            2.0,
        );
        // Mi-parcours = 4 m sur 8 m : au coin.
        let (p, _, _) = eval_track(&tr, BASE, 1.0);
        assert!((p.unwrap() - Vec3::new(0.0, 0.0, 4.0)).length() < 1e-4);
        // Premier tronçon vers +Z : lacet 0 ; second vers +X : lacet 90°.
        let first = eval_track(&tr, BASE, 0.5).1.unwrap();
        assert!(first.angle_between(Quat::IDENTITY) < 1e-4);
        let second = r_at(&tr, 1.5);
        assert!((second.to_euler(EulerRot::YXZ).0 - std::f32::consts::FRAC_PI_2).abs() < 1e-3);
    }

    fn r_at(tr: &TrackRt, t: f32) -> Quat {
        eval_track(tr, BASE, t).1.unwrap()
    }

    #[test]
    fn bounce_lifts_the_object_and_squashes_it_on_the_ground() {
        let tr = rt(
            track(r#"{"obj":"a","ease":"linear","bounce":{"height":1.0,"count":2,"squash":0.4}}"#),
            1.0,
        );
        // count 2 sur 1 s : apogée à 0,25 s et 0,75 s, contact à 0 / 0,5 / 1 s.
        let (apex, _, apex_scale) = eval_track(&tr, BASE, 0.25);
        assert!((apex.unwrap().y - 3.0).abs() < 1e-3, "BASE.y + height");
        assert!(
            (apex_scale.unwrap().y - 1.0).abs() < 1e-3,
            "pas d'écrasement en l'air"
        );
        let (ground, _, ground_scale) = eval_track(&tr, BASE, 0.5);
        assert!((ground.unwrap().y - 2.0).abs() < 1e-3);
        let gs = ground_scale.unwrap();
        assert!(
            gs.y < 0.7 && gs.x > 1.1,
            "écrasé et élargi au contact : {gs:?}"
        );
    }

    #[test]
    fn occlusion_pulls_the_camera_in_front_of_the_first_obstacle() {
        let wall = (Vec3::new(-5.0, 0.0, 3.0), Vec3::new(5.0, 4.0, 4.0));
        // Cible à l'origine, caméra à 10 m derrière un mur situé entre 3 et 4 m.
        let d = occlusion_limit(&[wall], Vec3::new(0.0, 1.0, 0.0), Vec3::Z, 10.0).unwrap();
        assert!((d - (3.0 - 0.35)).abs() < 1e-4, "juste avant le mur : {d}");
        // Voie libre dans l'autre sens.
        assert!(occlusion_limit(&[wall], Vec3::new(0.0, 1.0, 0.0), -Vec3::Z, 10.0).is_none());
        // Un mur plus loin que la caméra ne gêne pas.
        assert!(occlusion_limit(&[wall], Vec3::new(0.0, 1.0, 0.0), Vec3::Z, 2.0).is_none());
        // Le plus proche l'emporte.
        let near = (Vec3::new(-1.0, 0.0, 1.0), Vec3::new(1.0, 3.0, 2.0));
        let d = occlusion_limit(&[wall, near], Vec3::new(0.0, 1.0, 0.0), Vec3::Z, 10.0).unwrap();
        assert!((d - 0.65).abs() < 1e-4);
        // Une boîte qui contient la cible est ignorée (acteur dans un pavillon).
        let around = (Vec3::splat(-2.0), Vec3::splat(2.0));
        assert!(occlusion_limit(&[around], Vec3::ZERO, Vec3::X, 10.0).is_none());
    }

    /// Décor de test : un mur large (x ∈ [-1,5 ; 1,5], z ∈ [2 ; 3]) derrière la cible, que la
    /// caméra (lacet 0, ici à +Z) doit éviter. Il faut ≈ 37° de lacet pour passer à côté.
    fn wall() -> [(Vec3, Vec3); 1] {
        [(Vec3::new(-1.5, 0.0, 2.0), Vec3::new(1.5, 4.0, 3.0))]
    }
    const TARGET: Vec3 = Vec3::new(0.0, 1.0, 0.0);
    const PARAMS: AvoidParams = AvoidParams {
        min_distance: 2.5,
        max_orbit: 75.0,
    };

    fn view_is_clear(boxes: &[(Vec3, Vec3)], yaw: f32, pitch: f32, dist: f32) -> bool {
        let (y, p) = (yaw.to_radians(), pitch.to_radians());
        let dir = Vec3::new(p.cos() * y.sin(), p.sin(), p.cos() * y.cos());
        view_room(boxes, TARGET, dir, dist).is_none()
    }

    #[test]
    fn a_free_view_is_left_untouched() {
        let mut st = AvoidState::new();
        let (yaw, dist) = avoid_obstacles(&[], TARGET, 30.0, 10.0, 6.0, &PARAMS, &mut st, 0.0);
        assert_eq!((yaw, dist), (30.0, 6.0));
        assert_eq!(st.yaw_off, 0.0);
    }

    #[test]
    fn a_blocked_camera_orbits_to_the_nearest_clear_side() {
        let boxes = wall();
        assert!(!view_is_clear(&boxes, 0.0, 0.0, 6.0));
        let mut st = AvoidState::new();
        let (yaw, dist) = avoid_obstacles(&boxes, TARGET, 0.0, 0.0, 6.0, &PARAMS, &mut st, 0.0);
        assert!(
            yaw.abs() > 0.0 && yaw.abs() <= 75.0,
            "contournement borné : {yaw}"
        );
        assert!(
            view_is_clear(&boxes, yaw, 0.0, 6.0),
            "la nouvelle vue est dégagée"
        );
        assert_eq!(dist, 6.0, "on contourne, on ne se rapproche pas");
        // C'est le plus petit lacet dégagé (pas de 12°) : celui d'avant est bouché.
        assert!(!view_is_clear(&boxes, yaw - yaw.signum() * 12.0, 0.0, 6.0));
    }

    #[test]
    fn max_orbit_caps_the_swing_then_the_camera_moves_closer() {
        let boxes = wall();
        for max_orbit in [0.0, 24.0] {
            let p = AvoidParams {
                max_orbit,
                ..PARAMS
            };
            let mut st = AvoidState::new();
            let (yaw, dist) = avoid_obstacles(&boxes, TARGET, 0.0, 0.0, 6.0, &p, &mut st, 0.0);
            assert_eq!(yaw, 0.0, "max_orbit {max_orbit} : pas de tour de la cible");
            // Mur à 2 m − marge 0,35 = 1,65 m, relevé à `min_distance`.
            assert_eq!(dist, 2.5, "max_orbit {max_orbit} : repli sur min_distance");
        }
    }

    #[test]
    fn the_camera_slides_at_a_bounded_speed_when_the_view_clears_up() {
        // Caméra déjà contournée de 48° ; le mur disparaît : retour au lacet voulu sans saut.
        let mut st = AvoidState {
            yaw_off: 48.0,
            ..AvoidState::new()
        };
        let dt = 1.0 / 30.0;
        let mut prev = 48.0;
        let mut t = 0.0;
        // Première image : dt = 0 (instant de référence), rien ne bouge.
        let (yaw, _) = avoid_obstacles(&[], TARGET, 0.0, 0.0, 6.0, &PARAMS, &mut st, t);
        assert_eq!(yaw, 48.0);
        for _ in 0..40 {
            t += dt;
            let (yaw, _) = avoid_obstacles(&[], TARGET, 0.0, 0.0, 6.0, &PARAMS, &mut st, t);
            assert!(prev - yaw <= 45.0 * dt + 1e-3, "saut : {prev} → {yaw}");
            assert!(yaw <= prev, "retour monotone");
            prev = yaw;
        }
        assert_eq!(prev, 0.0, "revenu au lacet demandé en moins d'une seconde");
    }

    #[test]
    fn motion_blur_sub_frames_do_not_speed_up_the_slide() {
        // Trois appels à des instants très proches (sous-images d'une même image) ne font
        // pas glisser trois fois plus vite qu'un seul appel.
        let run = |offsets: &[f32]| {
            let mut st = AvoidState {
                yaw_off: 48.0,
                ..AvoidState::new()
            };
            avoid_obstacles(&[], TARGET, 0.0, 0.0, 6.0, &PARAMS, &mut st, 0.0);
            let mut out = 0.0;
            for k in 1..=10 {
                for o in offsets {
                    let t = k as f32 / 30.0 + o;
                    out = avoid_obstacles(&[], TARGET, 0.0, 0.0, 6.0, &PARAMS, &mut st, t).0;
                }
            }
            out
        };
        let single = run(&[0.0]);
        let sub = run(&[-0.004, 0.0, 0.004]);
        assert!(
            (single - sub).abs() < 2.0,
            "1 appel : {single}, 3 sous-images : {sub}"
        );
    }

    #[test]
    fn the_distance_relaxes_gradually_after_an_obstacle() {
        let boxes = wall();
        let p = AvoidParams {
            max_orbit: 0.0,
            ..PARAMS
        };
        let mut st = AvoidState::new();
        let (_, d0) = avoid_obstacles(&boxes, TARGET, 0.0, 0.0, 6.0, &p, &mut st, 0.0);
        assert_eq!(d0, 2.5);
        // Le mur disparaît : la distance remonte de 1,5 × 6 m/s, sans claquer à 6 m d'un coup.
        let (_, d1) = avoid_obstacles(&[], TARGET, 0.0, 0.0, 6.0, &p, &mut st, 0.1);
        assert!((d1 - (2.5 + 6.0 * 1.5 * 0.1)).abs() < 1e-4, "{d1}");
        let (_, d2) = avoid_obstacles(&[], TARGET, 0.0, 0.0, 6.0, &p, &mut st, 2.0);
        assert_eq!(d2, 6.0, "finit par retrouver la distance demandée");
    }

    #[test]
    fn polyline_endpoints() {
        let pts = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
        assert_eq!(polyline_at(&pts, 0.0).0, Vec3::ZERO);
        assert_eq!(polyline_at(&pts, 1.0).0, Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(
            polyline_at(&[[1.0, 2.0, 3.0]], 0.5).0,
            Vec3::new(1.0, 2.0, 3.0)
        );
    }

    #[test]
    fn camera_resolution_merges_partial_poses() {
        let base = Cam {
            target: Vec3::ZERO,
            yaw: 10.0,
            pitch: 20.0,
            distance: 5.0,
            fov: 45.0,
        };
        let m = base.merged(&CamPose {
            distance: Some(9.0),
            target: Some([1.0, 2.0, 3.0]),
            ..Default::default()
        });
        assert_eq!((m.yaw, m.pitch, m.distance), (10.0, 20.0, 9.0));
        assert_eq!(m.target, Vec3::new(1.0, 2.0, 3.0));
        let mid = Cam::lerp(base, m, 0.5);
        assert_eq!(mid.distance, 7.0);
    }
}
