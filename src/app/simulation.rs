//! Boucle de simulation (Sprint 105a-1, extrait de `app/mod.rs` — code
//! inchangé, seulement déplacé) : `advance_play`/`sim_step`, accumulateur à
//! pas fixe, interpolation de poses de rendu.

use glam::{EulerRot, Quat, Vec3};
use std::collections::HashMap;

use crate::time_compat::Instant;

#[cfg(not(target_arch = "wasm32"))]
use super::scripting;
#[cfg(target_arch = "wasm32")]
use super::scripting_web;
use super::{AppState, NetworkPlayersState, multiplayer};
#[cfg(target_arch = "wasm32")]
use rilua::LuaApiMut;

/// Angle de plongée (radians) de la caméra de suivi par défaut : resserré derrière
/// l'épaule du personnage plutôt que le recul plus « isométrique » d'avant (~35°,
/// `0.62`) — plus proche d'une vue façon jeu d'action à la troisième personne.
pub(super) const DEFAULT_CHASE_PITCH: f32 = 0.75;

/// Recul (mètres) de la caméra de suivi par défaut : plus proche que l'ancien 11.0,
/// pour un cadrage plus serré façon caméra d'épaule.
pub(super) const DEFAULT_CHASE_DISTANCE: f32 = 7.0;

/// Décalage (mètres, axe Y) entre `player_position()` et la cible de la caméra de
/// suivi. `player_position()` renvoie `transform.position`, qui repère le CENTRE
/// pour la primitive `Capsule` (d'où l'ancien 0.8 ≈ mi-hauteur d'une capsule de 1 m
/// centrée à y=1.0, visant near le sommet) mais les PIEDS pour un mesh importé
/// (convention `physics.rs` : « un personnage a les pieds à l'origine »). Le héros
/// féérique (`assets/models/fairy_hero.glb`, ~1,95 m, pieds à l'origine) est monté
/// à `transform.position.y = 0.0` : viser la tête demande donc un décalage bien
/// plus grand qu'avec l'ancienne capsule centrée.
pub(super) const PLAYER_CAMERA_HEIGHT_OFFSET: f32 = 1.6;
/// Plateformer 2D : distance (unités, sur X) au-delà de laquelle un objet scripté
/// sans contrôleur est mis en sommeil — plus qu'un niveau entier (40), donc les
/// pièges du niveau courant et l'entrée du suivant restent actifs.
pub(super) const SCRIPT_CULL_DISTANCE: f32 = 48.0;
/// Coop (plateformer 2D à deux) : plafond du dézoom orthographique qui garde les
/// deux joueurs dans le cadre ; au-delà, le mur souple retient le meneur.
pub(super) const COOP_ORTHO_MAX: f32 = 17.0;
/// Coop : écart maximal (unités monde, sur X) entre les deux joueurs — au-delà,
/// celui qui s'éloigne est retenu (« laisse »). 18 u tiennent dans le cadre au
/// dézoom maximal dès le 4:3 (17 × 1,33 ≈ 22,7 u de large). Indépendant de la
/// caméra : identique en temps réel et en pas simulés (pilote).
pub(super) const COOP_MAX_GAP: f32 = 18.0;
/// Hauteur d'apparition du joueur au départ direct d'un niveau (même convention
/// que les portes du jeu : juste au-dessus du sol à y = 0).
const PLAYER_START_Y: f32 = 0.5;

/// Vitesse (rad/s) de la rotation « tank » manuelle (A/D tenus). Constante dédiée,
/// distincte de `Controller::turn_speed` : ce dernier (10 rad/s) est un taux de
/// *rattrapage* de l'orientation automatique (amorti exponentiel, la vitesse retombe
/// en approchant la cible) — tenu en continu comme vitesse brute, il ferait tourner
/// le personnage à ~570°/s, impossible à doser.
/// 3 rad/s ≈ 170°/s : demi-tour en ~1 s, vif mais contrôlable.
const MANUAL_TURN_SPEED: f32 = 3.0;

/// Nombre maximal de chasseurs (`AiChaser`) qui poursuivent activement la
/// **même** cible en même temps (cf. le bloc de pilotage IA plus haut) : au-delà,
/// les monstres en surnombre restent en place plutôt que de tous converger d'un
/// coup — sans ce plafond, un joueur seul face à plusieurs monstres se faisait
/// acculer contre un mur en quelques secondes, sans fenêtre de riposte. 2 = toujours
/// une vraie menace à plusieurs (pas trivialisé à un seul assaillant), sans jamais
/// submerger instantanément.
const MAX_ACTIVE_CHASERS_PER_TARGET: usize = 2;

/// Portée de détection (m) au-delà de laquelle un `AiChaser` reste totalement
/// immobile, quelle que soit la cible la plus proche parmi `candidate_targets`
/// (le plafond ci-dessus étale l'arrivée des chasseurs dans le temps, mais avec
/// un seul joueur solo, n'empêche pas la convergence *finale* : au bout d'assez
/// de temps, tous les monstres de la carte se relaient jusqu'à l'unique cible,
/// même partis de l'autre bout de l'arène). ~9 m : sur l'arène embarquée (24×24 m,
/// monstres à ±8 m du centre, joueurs qui apparaissent près du centre), seul 1-2
/// monstres réagissent tant qu'on reste près du point d'apparition — les
/// autres ne s'activent que si on s'aventure dans leur secteur.
const CHASER_DETECT_RANGE: f32 = 9.0;

/// Portée d'éveil (m) de l'archétype `Furtive` (GDD_MMORPG.md §5.4 : « éveil réduit
/// (< 9 m) mais vitesse accrue éveillée ») — plus courte que `CHASER_DETECT_RANGE` et,
/// contrairement à elle, appliquée **en toute circonstance** (pas seulement en réseau) :
/// c'est justement ce délai d'éveil court qui doit permettre au contre-jeu « l'Éclaireur
/// la déclenche de loin » d'exister aussi en solo.
const FURTIVE_DETECT_RANGE: f32 = 5.0;

/// Délai de grâce (filet de secours) : une créature `attackable` dont aucun
/// `Snapshot` serveur n'est arrivé depuis ce délai reprend sa simulation locale
/// plutôt que de rester figée pour toujours (room jamais rejointe avec succès,
/// scène serveur désynchronisée, ou serveur qui cesse de diffuser en cours de
/// partie). Utilisé par `run_object_scripts` (script local sauté ou non) et par
/// le ciblage IA (`sim_step`, `chase_blocked`) — même seuil pour les deux, une
/// créature ne doit pas rester scriptée-serveur pour l'un et locale pour l'autre.
const CREATURE_SNAPSHOT_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(2500);

/// Écart angulaire **signé le plus court** (radians, dans [-π, π]) de `cur` vers
/// `target` — jamais plus d'un demi-tour, quel que soit l'enroulement des angles.
fn shortest_angle(cur: f32, target: f32) -> f32 {
    let mut diff = (target - cur) % std::f32::consts::TAU;
    if diff > std::f32::consts::PI {
        diff -= std::f32::consts::TAU;
    } else if diff < -std::f32::consts::PI {
        diff += std::f32::consts::TAU;
    }
    diff
}

/// Fait tourner `cur` (radians) vers `target` par le plus court chemin, en amorti
/// **exponentiel** : chaque seconde comble une fraction `1 - e^(-rate)` de l'écart
/// restant — rapide au départ, doux à l'approche, sans jamais « claquer » sur la
/// cible (contrairement à l'ancienne rotation à vitesse constante + arrêt sec).
/// La forme `1 - e^(-rate·dt)` rend le taux indépendant du framerate (deux pas de
/// dt/2 = un pas de dt). Utilisé pour l'orientation du joueur local (cf.
/// `advance_play`), purement cinématique — n'implique jamais le corps rigide :
/// forcer une rotation sur un corps en contact avec le décor déstabilisait le
/// solveur de contacts de rapier (vibrations).
pub(super) fn rotate_towards_smooth(cur: f32, target: f32, rate: f32, dt: f32) -> f32 {
    cur + shortest_angle(cur, target) * (1.0 - (-rate * dt).exp())
}

/// Convertit une entrée joystick/clavier `(mx, my)` (axes de l'écran : droite/haut)
/// en direction **monde** `(x, z)`, relative à l'orientation `yaw` de la caméra —
/// façon caméra de suivi à la Zelda : pousser le joystick « en haut » éloigne le
/// personnage de la caméra, quelle que soit sa rotation actuelle, plutôt que de
/// toujours avancer selon les mêmes axes du monde (ce qui rendait le déplacement
/// incohérent dès que la caméra pivotait). `yaw = 0`
/// laisse `(mx, my)` inchangé (compatible avec le comportement d'origine).
///
/// Appelée à la fois par `sim_step` (prédiction locale du joueur, caméra de *ce*
/// client) et par `network_client::poll_network` (valeur envoyée au serveur) :
/// le serveur, headless et sans caméra, reçoit ainsi directement une direction
/// monde déjà correcte — il n'a pas besoin de connaître l'orientation de qui que
/// ce soit.
pub(super) fn camera_relative_move(mx: f32, my: f32, yaw: f32) -> (f32, f32) {
    let (sin_y, cos_y) = yaw.sin_cos();
    let wx = mx * cos_y - my * sin_y;
    let wz = -mx * sin_y - my * cos_y;
    (wx, wz)
}

/// Même rotation que `camera_relative_move`, rendue dans la **convention
/// joystick** que consomment `drive_local_and_networked_players` et le serveur
/// (`NetworkInput::move_x/move_y` : x = +X monde, y positif = **−Z** monde, la
/// simulation appliquant `vz = −move_y × vitesse` — même convention que la
/// poussée « tank » et le gyroscope, cf. `network_client::network_move_axes`).
///
/// Avant le 24 septembre 2026, le Z **monde** de `camera_relative_move` était
/// passé tel quel à cette négation : l'axe Z était inversé deux fois, et
/// « avant » (W, flèche haut, stick, joystick tactile) ramenait le personnage
/// **vers** la caméra dès qu'elle était alignée sur Z (réflexion au lieu d'une
/// rotation — seul X restait juste).
pub(super) fn camera_relative_axes(mx: f32, my: f32, yaw: f32) -> (f32, f32) {
    let (wx, wz) = camera_relative_move(mx, my, yaw);
    (wx, -wz)
}

/// Décalage de recul caméra pour la frame courante (Sprint 1, `sprint10audit.md`) :
/// jitter dans le plan écran (axes droite/haut de la caméra), amplitude
/// proportionnelle à `camera_shake` et oscillante via `self.time` — pas de RNG à
/// état pour rester déterministe/rejouable comme le reste de la simulation
/// (cf. `deterministic_roll` dans `health.rs`). Ne mute jamais `self.camera` :
/// seul `Renderer::render` (via `OrbitCamera::view_proj_shaken`) l'applique,
/// la caméra de simulation (suivi joueur, IA, réseau) reste intacte.
impl AppState {
    /// Écouteur audio de l'image (position, regard) : la tête du joueur en VR
    /// (`vr_listener`), sinon la **cible** de la caméra de jeu (le joueur, d'où
    /// se mesure l'atténuation depuis toujours) regardant dans l'axe caméra.
    pub(crate) fn audio_listener(&self) -> (Vec3, Vec3) {
        self.vr_listener
            .unwrap_or_else(|| (self.camera.target, self.camera.target - self.camera.eye()))
    }

    pub(crate) fn camera_shake_offset(&self) -> Vec3 {
        // PHASE I Sprint 1 (accessibilité, §16.6) : `Settings::reduce_shake`,
        // copié dans `self.reduce_shake` (même patron que `music_volume`) —
        // coupe le recul caméra sans toucher `camera_shake`, dont d'autres
        // systèmes (flash de dégâts) restent indépendants.
        if self.fx.reduce_shake || self.fx.camera_shake <= 0.0 {
            return Vec3::ZERO;
        }
        let forward = (self.camera.target - self.camera.eye()).normalize_or_zero();
        let right = forward.cross(Vec3::Y).normalize_or_zero();
        let up = right.cross(forward);
        // Amplitude (mètres) au pic (camera_shake = 1) : assez sensible pour se
        // sentir sans désorienter la visée.
        const AMPLITUDE: f32 = 0.12;
        let t = self.time;
        let jx = (t * 47.0).sin() + (t * 71.0).sin() * 0.5;
        let jy = (t * 59.0).sin() + (t * 83.0).sin() * 0.5;
        (right * jx + up * jy) * AMPLITUDE * self.fx.camera_shake
    }

    /// Rapproche `self.camera` de sa cible quand un décor solide se trouve entre
    /// les deux (spherecast simplifié en rayon unique, cf. le document utilisateur
    /// sur le pilotage manette) : sans ça, la caméra troisième personne traverse
    /// les murs dès que le joueur passe à proximité. Le rayon part `CAMERA_
    /// COLLISION_SKIP` mètres après `target` plutôt que dessus : sinon il
    /// accrocherait le collider du joueur lui-même (juste sous la cible caméra,
    /// cf. `PLAYER_CAMERA_HEIGHT_OFFSET`) et coincerait la caméra au ras du
    /// personnage. `collision_distance` reste `None` (distance désirée inchangée)
    /// dès que la voie est libre — pas de rattrapage progressif nécessaire, un
    /// rayon par frame suffit et évite toute caméra qui « traîne » en sortant
    /// d'un couloir.
    pub(super) fn update_camera_collision(&mut self) {
        const SKIP: f32 = 0.35;
        const MARGIN: f32 = 0.25;
        // Couches vues par le rayon : le bit 0 seulement. Le décor garde la
        // couche par défaut (= toutes les couches, bit 0 inclus) tandis que les
        // créatures (bits 1-26, `scene/demos/mmorpg/creatures.rs`) et la faune
        // (bits 27-31, `fauna.rs`) posent leur membership sur des bits ≥ 1
        // uniquement : une bête qui passe entre la caméra et le joueur ne doit
        // pas faire sauter la caméra (audit 2026-07-20, point C1 — un masque
        // `u32::MAX` accrochait tout). Résidu assumé : les fantômes réseau
        // héritent de la couche du joueur (défaut, bit 0 inclus) et restent
        // donc des obstacles caméra.
        const CAMERA_COLLISION_MASK: u32 = 1;
        self.camera.collision_distance = None;
        let Some(phys) = &self.physics else {
            return;
        };
        let desired = self.camera.distance;
        if desired <= SKIP {
            return;
        }
        let Some(dir) = (self.camera.eye() - self.camera.target).try_normalize() else {
            return;
        };
        let origin = self.camera.target + dir * SKIP;
        let max_toi = desired - SKIP;
        if let Some(hit) = phys.raycast(origin, dir, max_toi, CAMERA_COLLISION_MASK) {
            let clamped = (SKIP + hit.distance - MARGIN).max(0.3);
            self.camera.collision_distance = Some(clamped.min(desired));
        }
    }
}

/// Rayon mort du joystick virtuel (0..1) : en-deçà, l'entrée est ramenée à zéro plutôt
/// que transmise brute. Un joystick tactile/analogique imparfait ne revient pas
/// toujours exactement au centre au repos — sans seuil, ce résidu ferait dériver
/// lentement le personnage même sans action du joueur.
pub(super) const JOYSTICK_DEADZONE: f32 = 0.15;

/// Écrase `v` à zéro si sa longueur est sous `threshold` (rayon mort), puis
/// **remappe** la plage utile `[threshold, 1]` vers `[0, 1]` (même direction).
/// Sans ce remappage, l'entrée sautait d'un coup de 0 à `threshold` en sortant du
/// rayon mort — un « cran » perceptible au joystick, l'inverse d'un départ
/// progressif. Avec lui, la vitesse démarre à zéro exactement au bord du rayon
/// mort et monte continûment jusqu'au plein débattement.
pub(super) fn apply_deadzone(v: (f32, f32), threshold: f32) -> (f32, f32) {
    let len = (v.0 * v.0 + v.1 * v.1).sqrt();
    if len < threshold {
        return (0.0, 0.0);
    }
    let scaled = ((len - threshold) / (1.0 - threshold)).min(1.0);
    (v.0 / len * scaled, v.1 / len * scaled)
}

/// Déplacement (m) au-delà duquel un écart entre deux pas de simulation consécutifs
/// est traité comme une **téléportation** par l'interpolation de rendu (claqué sur la
/// pose finale au lieu d'être interpolé, cf. `blend_render_poses`). 0,5 m en 1/60 s
/// = 30 m/s : bien au-dessus de tout mouvement légitime du jeu (déplacement ≤ ~8 m/s,
/// recul compris), bien en dessous d'un vrai respawn/effet téléporté (plusieurs mètres).
const TELEPORT_SNAP_PER_STEP: f32 = 0.5;

/// Idem en course (HerRoad) : une voiture à 100 m/s avance de 1,7 m par pas sans être
/// téléportée ; seuls un retour au point de passage ou un redémarrage claquent.
const RACE_SNAP_PER_STEP: f32 = 4.0;

/// `true` si le transform est resté (à un epsilon de f32 près) sur la pose donnée —
/// sert à `restore_sim_poses` pour détecter qu'une écriture externe a eu lieu depuis
/// le dernier mélange de rendu. Comparaison à epsilon plutôt qu'exacte : par valeur
/// écrite puis relue, l'égalité bit à bit tiendrait, mais un epsilon protège des
/// copies intermédiaires éventuelles sans risquer de faux « externe ».
fn pose_matches(t: &crate::scene::Transform, (p, r, s): (Vec3, Quat, Vec3)) -> bool {
    (t.position - p).length_squared() < 1e-10
        && (t.scale - s).length_squared() < 1e-10
        && t.rotation.dot(r).abs() > 1.0 - 1e-6
}

/// Ce que la boucle de scripts de `run_object_scripts` a accumulé pendant un
/// tick, à appliquer par l'appelant (`sim_step`) une fois `scene.objects`
/// libéré de l'emprunt mutable de la boucle — cf. `run_object_scripts`.
struct ScriptRunOutcome {
    /// `emit()` de ce tick, délivrés aux scripts au tick **suivant** (cf. la
    /// doc de `AppState::game_events`).
    events_out: Vec<String>,
    /// `spawn(prefab_ref)` demandés, (référence de prefab, position).
    spawn_requests: Vec<(String, Vec3)>,
    /// `add_item(kind, n)` demandés.
    item_add_requests: Vec<(crate::scene::ItemKind, u32)>,
    /// Vibrations demandées (`vibrate(ms)`), en millisecondes.
    vibrations: Vec<f32>,
    /// Mélanges de réverbération demandés (`reverb(mix)`) — le dernier gagne.
    reverb_requests: Vec<f32>,
    /// Vie du joueur local après régénération passive et `damage()`/`heal()`
    /// éventuels des scripts, `None` si `hud_health` était déjà `None`.
    health: Option<f32>,
    /// Objets dont un script a changé `obj.visible` ce tick (index, visible) :
    /// leurs colliders sont (dés)activés après la boucle (`Physics::
    /// set_object_solid`) — la boucle emprunte `scene.objects`, pas `physics`.
    solid_changes: Vec<(usize, bool)>,
}

/// Avance la lecture des clips d'animation squelettale : indépendant des
/// scripts/tap actions (un objet skinné anime, script ou pas). Le bouclage
/// lui-même vit dans `Clip::sample_joint`, pas ici. Renvoie les marqueurs
/// (`"anim:<nom>"`) franchis ce tick, à fusionner par l'appelant dans
/// `events_in` pour une livraison aux scripts dès ce même tick (roadmap
/// post-audit 2026-09-03, plan de découpage de `sim_step`, lot 3.1.A —
/// extrait tel quel de `sim_step`, aucun changement de comportement).
fn advance_animation_clips(scene: &mut crate::scene::Scene, dt: f32) -> Vec<String> {
    let mut anim_notify_events: Vec<String> = Vec::new();
    for obj in scene.objects.iter_mut() {
        if let Some(anim) = obj.animation.as_mut() {
            let prev_time = anim.time;
            // Locomotion automatique (`AnimationState::locomotion`) : clip et poids
            // de mélange dérivés de la vitesse mesurée — remplace le fondu
            // classique ci-dessous pour cet objet (les deux temps avancent dedans).
            if !anim.apply_locomotion(obj.transform.position, dt) {
                anim.time += dt * anim.speed;
                // Fondu enchaîné : le clip quitté continue de jouer pendant
                // la transition (ne se fige pas), et `blend` avance vers 1.0 sur
                // `CROSSFADE_SECONDS` — au-delà, plus rien à faire (transition terminée,
                // `prev_clip` ignoré par le rendu tant que `blend == 1.0`).
                if anim.blend < 1.0 {
                    anim.prev_time += dt * anim.speed;
                    anim.blend = (anim.blend
                        + dt / crate::scene::AnimationState::CROSSFADE_SECONDS)
                        .min(1.0);
                }
            }
            if let crate::scene::MeshKind::Imported(mesh_idx) = obj.mesh
                && let Some(imported) = scene.imported.get(mesh_idx as usize)
                && let Some(markers) = imported.notifies.get(&anim.clip)
                && let Some(clip) = imported.clips.iter().find(|c| c.name == anim.clip)
            {
                for name in
                    crate::scene::notifies_crossed(markers, prev_time, anim.time, clip.duration)
                {
                    anim_notify_events.push(format!("anim:{name}"));
                }
            }
        }
    }
    anim_notify_events
}

/// Pilotage physique des objets « pilotables » (joueur local + joueurs
/// réseau) : vitesse horizontale (joystick + clavier + gyro) et saut,
/// appliqués avant le pas de simulation, puis orientation/clip d'animation
/// calculés pour application **après** `phys.step()` par l'appelant (jamais
/// sur le corps rigide directement, cf. la doc au site d'appel) — ces deux
/// derniers, comme `any_jump`, ne sont consommés qu'après le ciblage IA qui
/// suit dans `sim_step`, d'où leur retour ici plutôt qu'une application
/// immédiate.
///
/// Fonction libre plutôt que méthode `&mut self` (plan de découpage, lot
/// 3.1.D) : `phys` est déjà un emprunt exclusif de `self.physics` au site
/// d'appel (`if let Some(phys) = &mut self.physics`) — une méthode
/// supplémentaire prenant `&mut self` entrerait en conflit avec cet emprunt.
/// Signature à parts explicites (mêmes disjointes que l'original, qui les
/// empruntait déjà séparément dans le même bloc) pour rester appelable
/// depuis ce contexte sans réintroduire ce conflit.
///
/// Renvoie (player_facing, player_anim, any_jump). Extrait tel quel de
/// `sim_step`, aucun changement de comportement.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn drive_local_and_networked_players(
    phys: &mut crate::runtime::physics::Physics,
    scene: &crate::scene::Scene,
    network: &NetworkPlayersState,
    input_state: &super::PlayerInput,
    input_state2: &super::PlayerInput,
    coop: bool,
    freeze: bool,
    leash: Option<f32>,
    camera_yaw: f32,
    dt: f32,
) -> (Vec<(usize, f32)>, Vec<(usize, bool)>, bool) {
    let inp = input_state;
    // Mouvement combiné joystick/croix directionnelle + clavier (flèches/WASD),
    // puis tourné selon la caméra (cf. `camera_relative_axes`) : « en haut »
    // sur le joystick éloigne le personnage de la caméra, comme dans un jeu
    // à la Zelda, quelle que soit sa rotation actuelle.
    let joy = apply_deadzone(inp.joy, JOYSTICK_DEADZONE);
    let (raw_mx, raw_my) = clamp_move_vector(
        joy.0 + inp.key_move.0 + inp.gamepad_move.0,
        joy.1 + inp.key_move.1 + inp.gamepad_move.1,
    );
    let (mx, my) = camera_relative_axes(raw_mx, raw_my, camera_yaw);
    // Plateformer 2D (`Scene::platformer`) : déplacement sur X seulement, cf. plus bas.
    let lock_z = scene.platformer.is_some_and(|p| p.lock_z);
    let (tilt, space) = (inp.tilt, inp.jump);
    let (key_turn, key_thrust) = (inp.turn(), inp.thrust());
    // Coop : le joueur 2 lit sa propre entrée (`input_state2`), mêmes calculs.
    // `freeze` (séquence de mort de l'un) : les deux entrées locales sont neutres,
    // le survivant regarde sans bouger.
    let slot_inputs = |src: &super::PlayerInput| {
        let joy = apply_deadzone(src.joy, JOYSTICK_DEADZONE);
        let (rmx, rmy) = clamp_move_vector(
            joy.0 + src.key_move.0 + src.gamepad_move.0,
            joy.1 + src.key_move.1 + src.gamepad_move.1,
        );
        let (mx, my) = camera_relative_axes(rmx, rmy, camera_yaw);
        (
            rmx,
            rmy,
            mx,
            my,
            src.jump,
            src.tilt,
            src.turn(),
            src.thrust(),
        )
    };
    let neutral = (0.0, 0.0, 0.0, 0.0, false, (0.0, 0.0), 0.0, 0.0);
    let slot0 = if freeze {
        neutral
    } else {
        (raw_mx, raw_my, mx, my, space, tilt, key_turn, key_thrust)
    };
    let slot1 = if freeze {
        neutral
    } else {
        slot_inputs(input_state2)
    };
    let mut any_jump = false;
    // Coop : position X de chaque joueur local (slot 0, slot 1) pour la laisse.
    let mut slot_x: [Option<f32>; 2] = [None, None];
    if leash.is_some() {
        for o in &scene.objects {
            if let Some(c) = o.controller.as_ref()
                && c.input
                && o.visible
                && c.player_slot < 2
            {
                slot_x[usize::from(c.player_slot)] = Some(o.transform.position.x);
            }
        }
    }
    // Objets pilotés par un joueur réseau (cf. `multiplayer.rs`) :
    // chacun a son propre `NetworkInput`, distinct de `input_state`
    // (qui ne pilote que l'objet « joueur local », clavier/tactile/gyro de
    // cette instance — ex. l'éditeur desktop, ou un client sans réseau).
    // Un joueur vaincu (0 PV, GAMEDESIGN_EN_LIGNE.md §3.1) est exclu de
    // cette table : `net_input` devient `None` pour son objet, qui
    // retombe alors sur la branche locale ci-dessous (`inp.state`) — sans
    // effet indésirable sur un serveur headless, dont l'entrée locale
    // reste toujours neutre (aucun joueur ne pilote le serveur lui-même).
    // Spectateur immobile jusqu'à la fin de la manche, comme voulu.
    let network_by_index: HashMap<usize, multiplayer::NetworkInput> = network
        .network_players
        .iter()
        .filter(|(id, _)| network.network_health.get(id).copied().unwrap_or(1.0) > 0.0)
        .filter_map(|(id, &idx)| network.network_inputs.get(id).map(|inp| (idx, *inp)))
        .collect();
    // Orientation du joueur local : calculée ici puis appliquée **après**
    // `phys.step()` par l'appelant, directement sur `transform.rotation` — jamais
    // sur le corps rigide (cf. `set_position`/réconciliation réseau, même
    // principe). Un corps *dynamique* en contact avec le décor (mur, pilier)
    // dont on impose la rotation à chaque frame via `RigidBody::set_rotation`
    // déstabilisait le solveur de contacts de rapier — vibrations visibles
    // dès qu'on combinait beaucoup de rotation et de déplacement en même
    // temps. Inutile physiquement de toute façon : le collider est une capsule,
    // parfaitement symétrique autour de l'axe Y, donc une rotation de lacet
    // ne change jamais sa géométrie de collision.
    let mut player_facing: Vec<(usize, f32)> = Vec::new();
    // Clip du héros skinné (Idle/Walk), élu d'après l'intention de
    // déplacement de CE tick — joueur local comme joueurs réseau :
    // côté serveur, le clip choisi part tel quel dans
    // `EntityDelta.anim_clip` et anime le fantôme chez les autres.
    // Appliqué après la boucle par l'appelant, comme `player_facing` (emprunt
    // immuable ici) ; sans `AnimationState` (mesh non skinné), no-op.
    let mut player_anim: Vec<(usize, bool)> = Vec::new();
    for (idx, obj) in scene.objects.iter().enumerate() {
        let Some(ctrl) = &obj.controller else {
            continue;
        };
        if !ctrl.input && !ctrl.gyro {
            continue;
        }
        // Second joueur local : seulement en coop (sinon masqué et inerte).
        if ctrl.player_slot > 0 && !coop {
            continue;
        }
        let (raw_mx, raw_my, mx, my, space, tilt, key_turn, key_thrust) =
            if ctrl.player_slot == 1 { slot1 } else { slot0 };
        let inp_slot = if ctrl.player_slot == 1 {
            input_state2
        } else {
            input_state
        };
        let net_input = network_by_index.get(&idx);
        let (mx, my, space) = match net_input {
            Some(n) => (n.move_x.clamp(-1.0, 1.0), n.move_y.clamp(-1.0, 1.0), n.jump),
            None => (mx, my, space),
        };
        let mut vx = 0.0;
        let mut vz = 0.0;
        if ctrl.input && lock_z {
            // Plateformer 2D : gauche/droite **écran** = axe X monde, sans passer
            // par `camera_relative_move` (la caméra de côté regarde le long de Z,
            // la rotation relative enverrait le joueur dans la profondeur). Le
            // joueur réseau garde son entrée brute pour la même raison.
            let raw = match net_input {
                Some(n) => n.move_x.clamp(-1.0, 1.0),
                None => raw_mx,
            };
            vx += raw * ctrl.move_speed * phys.speed_scale;
            // Vent (zone scriptée) : pousse en l'air seulement.
            if phys.wind_x != 0.0 && !phys.is_grounded(idx) {
                vx += phys.wind_x;
            }
        } else if ctrl.input {
            vx += mx * ctrl.move_speed;
            if ctrl.auto_run_speed > 0.0 {
                // Course automatique (endless runner) : avance en continu en +Z ;
                // l'entrée verticale du joystick ne fait rien (seul X = voie compte).
                vz += ctrl.auto_run_speed;
            } else {
                vz += -my * ctrl.move_speed;
            }
        }
        if ctrl.gyro && net_input.is_none() {
            vx += tilt.0 * ctrl.move_speed;
            vz += -tilt.1 * ctrl.move_speed;
        }
        // Avance/recul « tank » (W/S clavier) : le long de l'orientation
        // *actuelle* du personnage plutôt que de la caméra, contrairement au
        // reste du déplacement. `-sin(yaw)`/`-cos(yaw)`
        // = même formule que l'inverse de `camera_relative_move` (yaw=0 ⇒ avant
        // = -Z, cf. `Physics::face_direction`).
        if ctrl.input && net_input.is_none() && key_thrust != 0.0 && !lock_z {
            let yaw = obj.transform.rotation.to_euler(EulerRot::YXZ).0;
            vx += key_thrust * ctrl.move_speed * -yaw.sin();
            vz += key_thrust * ctrl.move_speed * -yaw.cos();
        }
        // Saut : bouton tactile nommé (joueur local), ou Espace au clavier
        // (joueur local), ou demandé par l'`Input` réseau de ce joueur.
        let jump = (!ctrl.jump_button.is_empty()
            && inp_slot.buttons.contains(&ctrl.jump_button))
            || (space && ctrl.input)
            // Plateformer 2D : Haut / W sautent aussi (l'axe vertical n'a pas
            // d'autre usage une fois le déplacement verrouillé sur X).
            || (lock_z && ctrl.input && net_input.is_none() && raw_my > 0.5);
        // Laisse (coop) : le meneur ne peut pas s'éloigner de l'autre de plus de
        // `COOP_MAX_GAP` — il peut toujours sauter sur place et revenir.
        if let Some(gap) = leash
            && ctrl.input
            && net_input.is_none()
            && ctrl.player_slot < 2
            && let Some(ox) = slot_x[usize::from(1 - ctrl.player_slot)]
        {
            let x = obj.transform.position.x;
            if (vx > 0.0 && x - ox >= gap) || (vx < 0.0 && ox - x >= gap) {
                vx = 0.0;
            }
        }
        let jump_speed = (2.0 * 9.81 * ctrl.jump_height.max(0.0)).sqrt();
        any_jump |= phys.control(idx, vx, vz, jump, jump_speed, ctrl.acceleration, dt);
        if ctrl.input {
            player_anim.push((idx, vx * vx + vz * vz > 1e-4));
        }
        // Oriente le personnage — seulement pour le joueur *local* : les autres
        // joueurs réseau reçoivent déjà leur orientation du serveur (cf.
        // `network_client::apply_local_network_position`), l'écraser ici avec
        // notre propre calcul créerait un conflit d'autorité.
        // Joueur réseau : son orientation vient de l'`aim_yaw` de son
        // `Input` — celle que **son** client prédit et affiche, pas un
        // recalcul local qui entrerait en conflit avec elle.
        if ctrl.input
            && let Some(n) = net_input
        {
            player_facing.push((idx, n.aim_yaw));
        }
        if ctrl.input && net_input.is_none() {
            let cur_yaw = obj.transform.rotation.to_euler(EulerRot::YXZ).0;
            let new_yaw = if key_turn != 0.0 {
                // Rotation « tank » manuelle (A/D) : prioritaire sur la rotation
                // automatique vers la direction de déplacement, qui se
                // battrait sinon contre l'intention explicite du joueur.
                // Vitesse dédiée (`MANUAL_TURN_SPEED`), pas `turn_speed` : ce
                // dernier (10 rad/s ≈ 570°/s) est calibré pour *rattraper* une
                // direction, pas pour être **tenu** — tenu, il rend le pilotage
                // impossible à doser (un quart de tour par frame de retard).
                cur_yaw + key_turn * MANUAL_TURN_SPEED * dt
            } else if key_thrust != 0.0 {
                // W/S « tank » : le personnage garde son orientation, ne tourne
                // jamais pour « faire face » au déplacement — sinon reculer
                // (vecteur de vitesse pointant vers l'arrière) le ferait pivoter
                // à 180° en continu.
                cur_yaw
            } else if vx * vx + vz * vz > 1e-6 {
                // Rotation vers la direction de déplacement en amorti
                // **exponentiel** (rapide au départ, doux à l'approche) plutôt
                // qu'à vitesse constante + arrêt sec (`rotate_towards`) : la
                // vitesse angulaire constante donnait un pivot mécanique qui
                // « claquait » en fin de course.
                let target_yaw = (-vx).atan2(-vz);
                rotate_towards_smooth(cur_yaw, target_yaw, ctrl.turn_speed, dt)
            } else if !ctrl.fire_button.is_empty() && input_state.gamepad_yaw != 0.0 {
                // Immobile avec une arme à distance équipée et le stick droit
                // activement poussé : le personnage suit l'orbite libre de la
                // caméra plutôt que de garder son cap — sans ça, viser à l'arrêt
                // en orbitant la caméra désaligne le réticule central
                // (`editor::crosshair`) de la direction réelle du tir
                // (`fireball.rs`, qui part de `transform.rotation`, pas de
                // `camera.yaw`). Gardé au `!= 0.0`, pas juste « immobile » : sans
                // ce garde-fou, un joueur qui n'a jamais touché le stick droit se
                // ferait pivoter vers le yaw caméra par défaut, indépendant de sa
                // vraie orientation de spawn.
                rotate_towards_smooth(cur_yaw, camera_yaw, ctrl.turn_speed, dt)
            } else {
                cur_yaw
            };
            player_facing.push((idx, new_yaw));
        }
    }
    (player_facing, player_anim, any_jump)
}

/// Pilotage et patrouille des créatures IA (`AiChaser`) : direction directe
/// vers la cible la plus proche parmi `candidate_targets`, plafond de
/// chasseurs actifs par cible, portées de détection par archétype (Furtive
/// réduite), éveil sonore Furtive, et chasse « scriptée » (créature à corps
/// cinématique — écrase la cible de patrouille Lua ancrée sur la position
/// réellement atteinte au pas précédent). No-op si `candidate_targets` est
/// vide (aucune cible vivante).
///
/// Fonction libre plutôt que méthode `&mut self` (plan de découpage, lot
/// 3.1.E — dernier lot du plan, le plus dense/le moins testé du moteur) :
/// même raison que `drive_local_and_networked_players`, `phys` est déjà un
/// emprunt exclusif de `self.physics` au site d'appel. Extrait tel quel de
/// `sim_step`, aucun changement de comportement.
#[allow(clippy::too_many_arguments)]
fn chase_and_patrol_ai_creatures(
    phys: &mut crate::runtime::physics::Physics,
    scene: &mut crate::scene::Scene,
    sim_curr_poses: &[(Vec3, Quat, Vec3)],
    candidate_targets: &[Vec3],
    chase_blocked: &[usize],
    network_has_players: bool,
    furtive_awake: &mut std::collections::HashSet<usize>,
    audio: &mut crate::runtime::audio::Audio,
    dt: f32,
) {
    if candidate_targets.is_empty() {
        return;
    }
    // Cible la plus proche parmi `candidate_targets` pour chaque chasseur
    // visible (GAMEDESIGN_EN_LIGNE.md §3.2), regroupée par cible choisie
    // (indice dans `candidate_targets`, pas la position elle-même : sert
    // au plafond ci-dessous).
    let mut by_target: HashMap<usize, Vec<(usize, f32)>> = HashMap::new();
    // Éveils `Furtive` à signaler ce tick (Phase O Sprint 1,
    // `sprint2audijeu0718.md`) : indices qui viennent de franchir la portée
    // d'éveil, collectés ici plutôt qu'appliqués en direct dans la boucle
    // (qui emprunte `scene.objects`) — `furtive_awake`/`audio` sont mis à
    // jour juste après, une fois la boucle terminée.
    let mut newly_awake_furtives: Vec<usize> = Vec::new();
    for (idx, obj) in scene.objects.iter().enumerate() {
        // Un monstre vaincu (invisible) ou d'une manche pas encore révélée
        // ne poursuit pas (et n'a de toute façon pas de corps physique tant
        // qu'il est masqué, cf. le filtre `visible` dans `Physics::build`).
        let Some(chaser) = obj.ai_chaser.as_ref() else {
            continue;
        };
        if !obj.visible {
            continue;
        }
        // Chantier 4.1 : créature scriptée temporairement hors
        // chasse (visée gelée, simulation possédée par le
        // serveur) — elle ne consomme pas non plus de place dans
        // le plafond de chasseurs actifs.
        if chase_blocked.contains(&idx) {
            continue;
        }
        let (target_i, dist_sq) = candidate_targets
            .iter()
            .enumerate()
            .map(|(i, &t)| (i, (t - obj.transform.position).length_squared()))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .expect("candidate_targets vérifié non vide ci-dessus");
        // Portée de détection, **réseau uniquement** (GAMEDESIGN_EN_LIGNE.md) :
        // le plafond ci-dessus étale l'ARRIVÉE des chasseurs dans le temps, mais avec
        // un seul joueur solo connecté, il n'empêche pas la convergence
        // *finale* — au bout d'assez de temps, tous les monstres de la
        // carte se relaient jusqu'à l'unique cible, même partis de l'autre
        // bout de l'arène. Volontairement limité au cas réseau
        // (`network_has_players`) plutôt qu'appliqué partout :
        // en solo, plusieurs démos (`Scene::brawl_demo` notamment) comptent
        // sur un chasseur qui **revient toujours** vers le joueur après un
        // recul (knockback) pour ne pas tomber dans le vide de l'arène —
        // une portée de détection universelle cassait ce ring-out en
        // laissant le rival immobile une fois repoussé trop loin (régression
        // détectée par `brawl_demo_rival_survives_two_hits_then_falls_on_
        // the_third`, qui ne teste rien de spécifique au réseau).
        // Créature scriptée (chantier 4.1) : hors de portée, elle
        // ne freine pas (`control` serait de toute façon un no-op
        // sur un corps scripté) — elle PATROUILLE, la position
        // écrite par son script Lua ce tick reste en place. Et sa
        // portée s'applique en toute circonstance (solo compris) :
        // la patrouille est le comportement par défaut de la carte
        // servie, contrairement aux chasseurs dynamiques dont le
        // ring-out de `brawl_demo` exige un retour permanent.
        let scripted = phys.is_scripted_body(idx);
        if (scripted || network_has_players) && dist_sq > CHASER_DETECT_RANGE * CHASER_DETECT_RANGE
        {
            if !scripted {
                phys.control(idx, 0.0, 0.0, false, 0.0, 0.0, dt);
            }
            continue;
        }
        // Éveil de l'archétype `Furtive` (GDD §5.4) : portée réduite,
        // appliquée en toute circonstance (pas seulement en réseau, cf.
        // `FURTIVE_DETECT_RANGE`) — c'est ce délai court qui permet au
        // contre-jeu « l'Éclaireur la déclenche de loin » d'exister aussi solo.
        if chaser.archetype == crate::scene::Archetype::Furtive
            && dist_sq > FURTIVE_DETECT_RANGE * FURTIVE_DETECT_RANGE
        {
            if !scripted {
                phys.control(idx, 0.0, 0.0, false, 0.0, 0.0, dt);
            }
            continue;
        }
        // Transition endormie → active (Phase O Sprint 1) : ce tick est le
        // premier où cette `Furtive` passe les deux gardes ci-dessus — pas
        // de ré-armement si le joueur ressort puis revient à portée (une
        // fois éveillée, elle le reste pour le reste de la partie, comme
        // `trigger_prev` pour les triggers de zone).
        if chaser.archetype == crate::scene::Archetype::Furtive && !furtive_awake.contains(&idx) {
            newly_awake_furtives.push(idx);
        }
        by_target.entry(target_i).or_default().push((idx, dist_sq));
    }
    // Un son perceptible par éveil (Phase O Sprint 1) : appliqué après la
    // boucle ci-dessus (qui emprunte `scene.objects`), pas dedans.
    for idx in newly_awake_furtives {
        furtive_awake.insert(idx);
        crate::runtime::sfx::play(audio, crate::runtime::sfx::Sfx::CreatureWake);
    }
    // Plafond de chasseurs actifs par cible : sans lui, TOUS les monstres
    // visibles convergent au même instant sur l'unique joueur présent (le cas
    // le plus courant en solo), acculant le joueur contre un mur en quelques
    // secondes sans la moindre fenêtre pour riposter ou fuir.
    // Recalculé chaque frame par distance : seuls les `MAX_ACTIVE_CHASERS_
    // PER_TARGET` chasseurs les plus proches d'une cible donnée avancent
    // réellement ce tick ; les autres restent en place (toujours visibles/
    // menaçants, juste pas en train de foncer) — un chasseur relégué reprend
    // la poursuite dès qu'un des premiers meurt ou s'éloigne, sans script ni
    // état à mémoriser d'une frame à l'autre.
    // Pas de chasse des créatures **scriptées** (chantier 4.1),
    // collectés ici (emprunt immuable de la scène pendant la
    // boucle) puis appliqués juste après — même idiome que
    // `player_facing`.
    let mut scripted_chase: Vec<(usize, Vec3, f32)> = Vec::new();
    for (target_i, mut group) in by_target {
        group.sort_by(|a, b| a.1.total_cmp(&b.1));
        let target = candidate_targets[target_i];
        for (rank, &(idx, _)) in group.iter().enumerate() {
            let scripted = phys.is_scripted_body(idx);
            if rank >= MAX_ACTIVE_CHASERS_PER_TARGET {
                // Un scripté relégué au-delà du plafond PATROUILLE
                // (position du script laissée en place) au lieu de
                // freiner — plus vivant, cohérent avec « toujours
                // menaçants, juste pas en train de foncer ».
                if !scripted {
                    phys.control(idx, 0.0, 0.0, false, 0.0, 0.0, dt);
                }
                continue;
            }
            let obj_pos = scene.objects[idx].transform.position;
            let ai = scene.objects[idx]
                .ai_chaser
                .as_ref()
                .expect("filtré ci-dessus : cet objet a un ai_chaser");
            // Multiplicateur d'archétype (GDD §5.4) : Meute/Furtive accélèrent
            // la poursuite, Colosse la ralentit — cf. `Archetype::speed_multiplier`.
            let speed = ai.speed * ai.archetype.speed_multiplier();
            if scripted {
                scripted_chase.push((idx, target, speed));
                continue;
            }
            let to_target = target - obj_pos;
            let dir = Vec3::new(to_target.x, 0.0, to_target.z);
            let (vx, vz) = if dir.length_squared() > 1e-6 {
                let d = dir.normalize() * speed;
                (d.x, d.z)
            } else {
                (0.0, 0.0)
            };
            phys.control(idx, vx, vz, false, 0.0, 0.0, dt);
        }
    }
    // Chasse scriptée : écrase la cible de patrouille que le
    // script Lua a écrite ce tick, ancrée sur la position
    // **réellement atteinte** au pas précédent (`sim_curr_poses`,
    // remplie en fin de `sim_step`) — additionner un pas de chasse
    // à la position déjà déplacée par le script ferait avancer la
    // créature à vitesse patrouille + chasse. La hauteur reste
    // celle écrite par le script (hover/drift préservés) ;
    // `resolve_scripted_moves` résout ensuite ce déplacement
    // contre le monde exactement comme la patrouille (glissement
    // le long des murs, dépénétration bornée).
    for (idx, target, speed) in scripted_chase {
        let (base, prev_rot) = sim_curr_poses.get(idx).map(|p| (p.0, p.1)).unwrap_or((
            scene.objects[idx].transform.position,
            scene.objects[idx].transform.rotation,
        ));
        let to = Vec3::new(target.x - base.x, 0.0, target.z - base.z);
        let dist = to.length();
        if dist < 1e-4 {
            continue;
        }
        let step = to / dist * (speed * dt).min(dist);
        if let Some(obj) = scene.objects.get_mut(idx) {
            let y = obj.transform.position.y;
            obj.transform.position = Vec3::new(base.x + step.x, y, base.z + step.z);
            // Rotation lissée vers la cible (convention yaw=0 ⇒
            // avant = -Z, cf. `Physics::face_direction`) — jamais
            // de claquement, cf. la preuve `mmorpg_creatures_
            // never_teleport_nor_snap_turn`. Ancrée sur la pose du
            // pas PRÉCÉDENT (comme la position) : le script vient
            // d'écrire son cap de patrouille ce tick, lisser
            // depuis ce cap-là ferait « claquer » l'orientation
            // affichée d'une frame à l'autre (patrouille et chasse
            // se disputeraient le cap à chaque tick).
            let cur_yaw = prev_rot.to_euler(EulerRot::YXZ).0;
            let target_yaw = (-to.x).atan2(-to.z);
            obj.transform.rotation =
                Quat::from_rotation_y(rotate_towards_smooth(cur_yaw, target_yaw, 6.0, dt));
            if let Some(anim) = obj.animation.as_mut() {
                anim.set_clip("Walk");
            }
        }
    }
}

pub(super) fn clamp_move_vector(mx: f32, my: f32) -> (f32, f32) {
    let len_sq = mx * mx + my * my;
    if len_sq > 1.0 {
        let len = len_sq.sqrt();
        (mx / len, my / len)
    } else {
        (mx, my)
    }
}

/// Cadence à pas fixe : ajoute le temps de la frame à l'accumulateur (borné contre la
/// « spirale de la mort »), puis renvoie le nombre de sous-pas de `fixed_dt` à exécuter
/// et l'accumulateur restant. Au-delà de `max` sous-pas, le reliquat est jeté (pas de
/// retard accumulé sur une machine trop lente).
pub(super) fn fixed_substeps(
    accumulator: f32,
    frame_dt: f32,
    fixed_dt: f32,
    max: u32,
) -> (u32, f32) {
    let mut acc = accumulator + frame_dt.min(0.25);
    let mut steps = 0;
    while acc >= fixed_dt && steps < max {
        acc -= fixed_dt;
        steps += 1;
    }
    if steps == max {
        acc = 0.0;
    }
    (steps, acc)
}

/// Une créature `attackable` ne doit sauter son script local que si le serveur
/// diffuse *réellement* ses positions récemment : sans ça, une room jointe sans
/// succès (gabarit introuvable côté serveur) ou une désynchronisation d'index de
/// scène ne délivre jamais de `Snapshot` la concernant, et elle resterait figée
/// pour toujours (aucun autre filet ne rétablit la simulation locale).
pub(super) fn creature_is_server_synced(
    last_snapshot: Option<Instant>,
    now: Instant,
    timeout: std::time::Duration,
) -> bool {
    last_snapshot.is_some_and(|t| now.duration_since(t) < timeout)
}

/// Retrouve l'indice d'un `SceneObject` par nom, avec un cache validé en O(1)
/// (audit perf du 15 septembre 2026 — pics de frame 100-400ms) : plusieurs
/// systèmes indépendants (boss, boss2, créatures à distance) refaisaient
/// chacun un scan linéaire complet de `scene.objects` par nom, jusqu'à
/// plusieurs dizaines de fois par sous-pas fixe. Aucun de ces systèmes ne
/// réordonne ni ne retire d'objets en cours de sous-pas (seuls des `push`
/// en fin de traitement), donc un indice validé au nom attendu reste
/// exact jusqu'au prochain scan invalidant — ce helper ne change *que*
/// la façon dont l'objet est retrouvé, jamais quel objet est retrouvé :
/// même résultat que l'ancien `.iter().position(|o| o.name == name)` à
/// l'identique, juste sans le refaire à chaque appel quand l'indice
/// précédent est encore bon.
pub(super) fn find_named_object_cached(
    scene: &crate::scene::Scene,
    cached: Option<usize>,
    name: &str,
) -> Option<usize> {
    if let Some(idx) = cached
        && scene.objects.get(idx).is_some_and(|o| o.name == name)
    {
        return cached;
    }
    scene.objects.iter().position(|o| o.name == name)
}

impl AppState {
    /// Bilan de perf périodique (audit du 16 juillet 2026) : toutes les
    /// `PERF_WINDOW` en mode Play actif, logue en `info` le FPS lissé et la
    /// **pire** frame de la fenêtre — c'est elle qui fait sentir les à-coups,
    /// pas la moyenne. Diagnostic lisible dans les logs d'un build joueur
    /// déployé (VPS, testeurs) sans ouvrir le panneau Profiler de l'éditeur.
    /// Les `dt` aberrants (> 0,5 s : throttle au repos, mise en veille) sont
    /// ignorés comme pour le FPS lissé ci-dessous.
    fn log_perf_window(&mut self, now: Instant, dt: f32) {
        const PERF_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);
        if !self.playing || self.paused {
            // Hors Play la boucle throttle volontairement : une fenêtre en cours
            // mélangerait des frames throttlées — on repart de zéro.
            self.perf.perf_window_start = now;
            self.perf.perf_window_worst_dt = 0.0;
            return;
        }
        if dt > 1e-4 && dt < 0.5 {
            self.perf.perf_window_worst_dt = self.perf.perf_window_worst_dt.max(dt);
        }
        if now.duration_since(self.perf.perf_window_start) >= PERF_WINDOW {
            if self.perf.perf_window_worst_dt > 0.0 {
                log::info!(
                    "Perf : {:.0} FPS lissés, pire frame {:.1} ms (pire sim {:.1} ms) \
                     sur les 10 dernières s",
                    self.perf.fps,
                    self.perf.perf_window_worst_dt * 1000.0,
                    self.perf.perf_window_worst_sim * 1000.0
                );
            }
            self.perf.perf_window_start = now;
            self.perf.perf_window_worst_dt = 0.0;
            self.perf.perf_window_worst_sim = 0.0;
        }
    }

    /// Enregistre la durée d'`advance_play` de la frame courante pour le bilan de
    /// perf (cf. `log_perf_window`) — appelé par `Renderer::render`, seul endroit
    /// qui voit la frame entière.
    pub fn note_sim_duration(&mut self, d: std::time::Duration) {
        self.perf.perf_window_worst_sim = self.perf.perf_window_worst_sim.max(d.as_secs_f32());
    }

    /// Avance la simulation d'exactement `n` pas fixes de 1/60 s, immédiatement
    /// et sans dépendre de l'horloge réelle (contrairement à `advance_play`, qui
    /// mesure `dt` entre deux frames) — pas-à-pas déterministe du pont de
    /// pilotage (`crate::pilot`) et de la console (`step <n>`). Ne fait rien
    /// hors Play : la physique n'est construite qu'à l'entrée en Play (cf. les
    /// transitions dans `advance_play`), un pas hors Play muterait la scène
    /// d'édition sans snapshot de restauration. Renvoie `true` si les pas ont
    /// été exécutés.
    pub fn advance_steps(&mut self, n: u32) -> bool {
        if !self.playing {
            return false;
        }
        // Front d'entrée en Play pas encore traité (il vit dans `advance_play`,
        // porté par la boucle de rendu — qui peut être au ralenti, fenêtre
        // masquée/occultée) : le déclencher d'abord, sinon les pas simuleraient
        // sans monde physique (`self.physics` encore `None`) — aucun objet
        // pilotable ne bougerait (constaté à l'audit du 19 juillet 2026).
        if !self.was_playing {
            self.advance_play();
        }
        // Même règle que `advance_play` : le regard VR dirige la caméra.
        if let Some(yaw) = self.vr_camera_yaw {
            self.camera.yaw = yaw;
        }
        for _ in 0..n {
            self.sim_step(1.0 / 60.0);
        }
        true
    }

    /// Mode « film » (`crate::film`) : fait avancer **seulement** les clips
    /// d'animation squelettale de `dt` secondes, sans Play, sans physique ni
    /// scripts — la scène reste exactement telle que le réalisateur l'a posée,
    /// les personnages animés bougent quand même.
    pub fn film_advance_animations(&mut self, dt: f32) {
        advance_animation_clips(&mut self.scene, dt);
    }

    /// Arrêt **synchrone** de Play (roadmap post-audit UX v2 2026-09-04, 3.4) :
    /// à appeler avant tout changement de scène (Ouvrir, Démos, Nouvelle
    /// scène…) demandé pendant une partie. Sans ça, `advance_play` détectait
    /// le front de sortie *après* le remplacement de la scène et réécrivait
    /// par-dessus les objets de l'ancienne (`play_snapshot`). Sans effet hors
    /// Play.
    pub fn stop_play(&mut self) {
        if !self.playing && !self.was_playing {
            return;
        }
        self.playing = false;
        if self.was_playing {
            self.on_play_stopped();
        }
        self.was_playing = false;
    }

    /// Front de sortie de Play : restaure les objets d'avant la partie et le
    /// contexte d'édition (caméra, sélection, drapeau « modifié » — roadmap
    /// 3.4). Le drapeau reprend sa valeur d'avant Play, sauf si les réglages
    /// de scène hors objets (lumière, HUD… édités en pause) ont changé entre
    /// temps : ceux-là ne sont pas restaurés, ils restent à enregistrer.
    pub(super) fn on_play_stopped(&mut self) {
        self.race_request_reset();
        self.camera_zoom = None;
        self.zone_slow_until = 0.0;
        self.scene.objects = self.play_snapshot.clone();
        // cf. AUDIT_MMORPG.md §4.2 : même raison qu'à `restart_game`.
        self.clear_network_players();
        self.clear_fireballs();
        self.clear_creature_shots();
        self.clear_boss_shots();
        self.clear_boss2_hazards();
        self.physics = None;
        self.paused = false;
        self.hud_health = None;
        self.fx.damage_flash = 0.0;
        self.fx.attack_flash = 0.0;
        self.attack.attack_cooldown_remaining = 0.0;
        self.attack.attack_projectile = None;
        self.attack.attack_charge = None;
        self.attack.stagger.clear();
        // Poses d'interpolation de rendu périmées (la scène vient d'être restaurée
        // depuis le snapshot d'édition) : ne surtout pas les mélanger au retour en Play.
        self.sim_poses.sim_prev_poses.clear();
        self.sim_poses.sim_curr_poses.clear();
        self.sim_poses.sim_render_poses.clear();
        self.wave = 0;
        self.win_time = None;
        self.lost = false;
        // L'orbite éditeur est toujours en perspective (cf. `OrbitCamera::ortho_height`).
        self.camera.ortho_height = 0.0;
        self.pending_respawn = None;
        self.death_pos = None;
        self.clear_selection();
        self.audio.stop_all();
        if let Some(ctx) = self.edit_context.take() {
            self.camera.target = ctx.camera_target;
            self.camera.distance = ctx.camera_distance;
            self.camera.yaw = ctx.camera_yaw;
            self.camera.pitch = ctx.camera_pitch;
            self.fly_cam = ctx.fly_cam;
            let len = self.scene.objects.len();
            self.selected = ctx.selected.into_iter().filter(|&i| i < len).collect();
            self.selection = ctx
                .selection
                .filter(|&i| i < len)
                .or_else(|| self.selected.first().copied());
            self.selected_light = ctx
                .selected_light
                .filter(|&i| i < self.scene.point_lights.len());
            let settings_changed = ctx.settings_fingerprint != self.scene_settings_fingerprint();
            self.scene_dirty = ctx.scene_dirty || settings_changed;
        }
    }

    /// En mode Play : scripts Lua + simulation physique (delta-time).
    /// Au démarrage de Play, capture l'état ; à l'arrêt, le restaure.
    pub fn advance_play(&mut self) {
        // chargements asynchrones (imports glTF, sons décodés, script IA) prêts cette frame
        self.poll_imports();
        self.poll_ai();
        self.poll_network();
        self.audio.update();
        let listener = self.audio_listener();
        self.audio.update_listener(listener);

        let now = Instant::now();
        let dt = (now - self.perf.last_frame).as_secs_f32();
        self.perf.last_frame = now;

        // FPS lissé (EMA) ; ignore les dt aberrants (première frame, throttle au repos).
        if dt > 1e-4 && dt < 0.5 {
            let inst = 1.0 / dt;
            self.perf.fps = if self.perf.fps == 0.0 {
                inst
            } else {
                self.perf.fps * 0.9 + inst * 0.1
            };
        }
        self.log_perf_window(now, dt);

        // transitions Edit <-> Play
        if self.playing && !self.was_playing {
            // Contexte d'édition mis de côté avant que Play ne touche à la
            // caméra et à la sélection (roadmap post-audit UX v2 2026-09-04,
            // 3.4) — rendu par `on_play_stopped`.
            self.edit_context = Some(super::EditContext {
                camera_target: self.camera.target,
                camera_distance: self.camera.distance,
                camera_yaw: self.camera.yaw,
                camera_pitch: self.camera.pitch,
                selection: self.selection,
                selected: self.selected.clone(),
                selected_light: self.selected_light,
                fly_cam: self.fly_cam,
                scene_dirty: self.scene_dirty,
                settings_fingerprint: self.scene_settings_fingerprint(),
            });
            self.play_snapshot = self.scene.objects.clone();
            // Nouvelle partie : compteur de morts et point de contrôle du mode
            // plateformer 2D repartent de zéro (ils survivent à `restart_game`).
            self.deaths = 0;
            self.checkpoint = None;
            self.pending_respawn = None;
            self.death_pos = None;
            self.deaths_by_slot = [0, 0];
            self.death_player = 0;
            // Coop (plateformer 2D à deux) : le second joueur n'existe que si le
            // mode est actif — masqué sinon, *avant* le snapshot et la physique.
            if let Some(pl) = self.scene.platformer {
                for o in &mut self.scene.objects {
                    if let Some(c) = o.controller.as_ref()
                        && c.input
                        && c.player_slot > 0
                    {
                        o.visible = pl.coop;
                    }
                }
                self.play_snapshot = self.scene.objects.clone();
            }
            self.run_time = 0.0;
            self.hud_texts.clear();
            // Départ direct à un niveau (sélecteur de mondes) : point de contrôle posé
            // sur son apparition, joueur téléporté après la construction de la physique.
            self.start_level_pending = self.start_level.take();
            // Manche 1 révélée, suivantes masquées, *avant* de construire la physique
            // (cf. `init_waves` : les monstres masqués n'ont pas de corps rigide).
            self.init_waves();
            self.physics = Some(crate::runtime::physics::Physics::build(&self.scene));
            if let Some(n) = self.start_level_pending.take()
                && let Some(pl) = self.scene.platformer
            {
                let cp = Vec3::new(n as f32 * pl.level_spacing, PLAYER_START_Y, pl.plane_z);
                self.checkpoint = Some(cp);
                self.place_player(cp);
            }
            // sons en autoplay (gain atténué par la distance à la caméra, panning
            // stéréo caméra→source si spatialisé — Sprint 104) : lus **en flux**
            // (`play_music_streaming_gain`, `StreamingSoundData`) plutôt que
            // décodés entièrement en mémoire — une musique/ambiance longue ne
            // provoque plus de pic mémoire au démarrage du mode Play.
            // Spatialisés : re-mixés à chaque image depuis l'écouteur
            // (`audio_listener`, `Audio::update_listener`) — plus figés ici.
            let listener = self.audio_listener();
            let clips: Vec<(String, f32, Option<Vec3>)> = self
                .scene
                .objects
                .iter()
                .filter_map(|o| {
                    let a = o.audio.as_ref()?;
                    if !a.autoplay || a.clip.is_empty() {
                        return None;
                    }
                    // `a.gain` (Sprint 126) : normalisation de loudness calculée à
                    // l'import, composée avec l'atténuation spatiale plutôt que
                    // l'écraser — les deux sont des facteurs multiplicatifs indépendants.
                    Some((
                        a.clip.clone(),
                        a.gain,
                        a.spatial.then_some(o.transform.position),
                    ))
                })
                .collect();
            for (c, gain, source) in clips {
                match source {
                    Some(pos) => self.audio.play_spatial_streaming(&c, gain, pos, listener),
                    None => self.audio.play_music_streaming_gain(&c, gain, 0.0),
                }
            }
            // Caméra de suivi : se cale d'emblée sur le joueur + adopte un bon angle de
            // jeu 3ᵉ personne (plongée douce + recul confortable) si aucune caméra de jeu
            // n'est définie.
            if self.scene.camera_follow
                && let Some(p) = self.camera_focus_position()
            {
                self.camera.target = p + Vec3::new(0.0, PLAYER_CAMERA_HEIGHT_OFFSET, 0.0);
                if self.scene.game_camera.is_none() {
                    self.camera.pitch = DEFAULT_CHASE_PITCH;
                    self.camera.distance = DEFAULT_CHASE_DISTANCE;
                }
            }
            // Caméra de jeu : applique le point de vue défini pour la scène.
            if let Some(gc) = self.scene.game_camera {
                self.camera.yaw = gc.yaw;
                self.camera.pitch = gc.pitch;
                self.camera.distance = gc.distance_for(self.camera.fovy, self.camera.aspect);
                // Vue orthographique de jeu (plateformer 2D) : seulement en Play,
                // remise à 0 (perspective) par `on_play_stopped`.
                self.camera.ortho_height = self.camera_zoom.unwrap_or(gc.ortho_height).max(0.0);
                if !self.scene.camera_follow {
                    self.camera.target = Vec3::from_array(gc.target);
                }
            }
        } else if !self.playing && self.was_playing {
            self.on_play_stopped();
        }
        if self.playing && !self.was_playing {
            // Une sélection/gizmo laissé actif depuis l'éditeur resterait cliquable et
            // modifierait `transform` en concurrence directe avec la physique qui pilote
            // désormais le même objet — symétrique au `clear_selection()` de la sortie
            // de Play ci-dessus.
            self.clear_selection();
            // Démarrage de Play : repart d'un accumulateur vide (pas de rafale initiale)
            // et sans poses d'interpolation héritées d'une partie précédente.
            self.sim_poses.sim_accumulator = 0.0;
            self.sim_poses.sim_prev_poses.clear();
            self.sim_poses.sim_curr_poses.clear();
            self.sim_poses.sim_render_poses.clear();
            self.win_time = None;
            self.lost = false;
            self.score = 0;
            self.game_events.clear();
            self.trigger_prev.clear();
            self.furtive_awake.clear();
            self.lua_vars.clear();
            self.respawn_queue.clear();
            self.inventory.clear();
            self.time = 0.0;
            // Relit la qualité visée (modifiable dans le panneau Export sans redémarrer
            // l'app) : s'applique dès ce lancement de Play, pas seulement au build exporté.
            // En mode Player, `BuildConfig` (fichier `~/.motor3derust/…`, no-op
            // sur wasm32 car basé sur `std::env::var("HOME")`) reste la source
            // pour `bloom`, mais `render_quality` doit primer depuis
            // `Settings` (roadmap.md, audit UX 2026-09-15) — seul réglage qui
            // persiste réellement côté web (`localStorage`) et que le joueur
            // peut changer lui-même (Paramètres › Qualité graphique). En
            // édition desktop, le panneau Export reste la seule source. Même
            // bascule que `Renderer::new_impl` (msaa/ombres), via
            // `build_config::effective_render_quality`.
            self.render_quality = crate::app::build_config::effective_render_quality(self.player);
            self.bloom_enabled = crate::app::build_config::BuildConfig::load().bloom;
            // La caméra libre est un outil d'édition : la caméra de jeu prend le
            // relais en Play, cf. `toggle_fly_cam`.
            self.fly_cam = false;
        }
        self.was_playing = self.playing;
        // Vie solo amorcée dès qu'un objet pilotable joue (roadmap post-audit
        // UX v2 2026-09-04, 1.2) — ici et non dans `Renderer::render`, pour
        // que le pont de pilotage fenêtre occultée (qui appelle `advance_play`
        // sans rendu) la voie aussi.
        self.ensure_play_health();
        if self.playing && !self.paused {
            self.play_grace = (self.play_grace - dt).max(0.0);
        }

        // Caméra libre de l'éditeur (hors Play) : survole la carte aux flèches +
        // Espace/C (bascule G), ou WASD + E/Q tant que le clic droit est tenu
        // (`fly_look`) — indépendamment de la simulation ci-dessous (gelée hors Play).
        if !self.playing && (self.fly_cam || self.fly_look) {
            self.update_fly_cam(dt);
        }

        // Hors Play : les clips squelettaux continuent de tourner — prévisualisation
        // d'édition, un GLB riggé « vit » dans la vue sans lancer Play. Seule la
        // lecture avance (au dt de frame, pas besoin du pas fixe : aucun script ni
        // physique n'en dépend) ; `dt` est borné pour qu'un retour d'onglet/veille ne
        // fasse pas sauter les fondus en cours. En Play, c'est `sim_step` qui avance.
        if !self.playing {
            let adt = dt.min(0.1);
            for obj in self.scene.objects.iter_mut() {
                if let Some(anim) = obj.animation.as_mut() {
                    anim.time += adt * anim.speed;
                    if anim.blend < 1.0 {
                        anim.prev_time += adt * anim.speed;
                        anim.blend = (anim.blend
                            + adt / crate::scene::AnimationState::CROSSFADE_SECONDS)
                            .min(1.0);
                    }
                }
            }
        }

        // En pause : on reste en mode Play (snapshot conservé) mais on gèle la
        // simulation (ni scripts, ni physique, ni avance du temps) — sauf si un pas
        // unique a été demandé (cf. `request_step`) : dans ce cas on laisse
        // passer exactement cette frame pour avancer d'un pas fixe, puis on regèle.
        let step_once = self.paused && self.step_requested;
        self.step_requested = false;
        if !self.playing || (self.paused && !step_once) {
            self.sim_poses.sim_accumulator = 0.0;
            self.race_pause_audio();
            return;
        }

        // --- Simulation découplée du rendu : pas de temps FIXE ---
        // On accumule le temps réel écoulé et on simule par incréments fixes, quel que
        // soit le framerate → physique et scripts déterministes, indépendants du FPS.
        const FIXED_DT: f32 = 1.0 / 60.0;
        const MAX_SUBSTEPS: u32 = 5;
        // Time scale : n'affecte que le temps *consommé* par la simulation,
        // jamais `dt` lui-même (déjà utilisé ci-dessus pour le FPS affiché) ni `FIXED_DT`.
        // Pas unique en pause : force exactement un pas, indépendamment de `time_scale`
        // (`self.sim_accumulator` vaut 0 en entrant ici, cf. le early-return ci-dessus
        // qui le remet à 0 à chaque frame gelée → accumulateur + FIXED_DT = exactement
        // un pas dans `fixed_substeps`).
        let sim_dt = if step_once {
            FIXED_DT
        } else {
            dt * self.time_scale.max(0.0)
        };
        // Jeu figé une fois gagné ou perdu (l'écran de fin attend « Rejouer »).
        if !self.lost && self.win_time.is_none() {
            let (steps, acc) = fixed_substeps(
                self.sim_poses.sim_accumulator,
                sim_dt,
                FIXED_DT,
                MAX_SUBSTEPS,
            );
            self.sim_poses.sim_accumulator = acc;
            // Avant de simuler, restaure l'état **exact** du dernier pas : les
            // transforms affichés contiennent la pose *mélangée* du rendu précédent
            // (cf. `blend_render_poses` ci-dessous), en retrait d'une fraction de pas
            // — simuler depuis cette pose lissée cumulerait une dérive (l'orientation
            // du joueur, notamment, est intégrée depuis `transform.rotation`).
            if steps > 0 {
                self.restore_sim_poses();
            }
            // VR : le regard dirige la caméra (cf. `vr_camera_yaw`), en dernier.
            if let Some(yaw) = self.vr_camera_yaw {
                self.camera.yaw = yaw;
            }
            for _ in 0..steps {
                self.sim_step(FIXED_DT);
            }
            // --- Interpolation de rendu ---
            // La simulation avance par pas fixes de 1/60 s, mais les frames de rendu
            // ne s'alignent jamais exactement dessus (écran 120 Hz, gigue de frame…) :
            // afficher la dernière pose brute donne un mouvement saccadé (« judder »,
            // 0 pas simulé à une frame, 2 à la suivante). On affiche donc un mélange
            // prev→curr pondéré par le temps restant dans l'accumulateur — le rendu
            // retarde d'au plus un pas (≤ 16,7 ms), imperceptible, contre une
            // trajectoire parfaitement continue à l'écran.
            self.blend_render_poses(self.sim_poses.sim_accumulator / FIXED_DT);
            self.race_camera(dt, self.sim_poses.sim_accumulator / FIXED_DT);

            // Ramassage par contact : le joueur récupère les pièces qu'il traverse.
            // Score +1 par pièce ; les pièces bonus (respawn_delay>0) réapparaissent.
            if let Some(p) = self.player_position() {
                let now = self.time;
                let hit = self.scene.collect_at(p, 0.7);
                if !hit.is_empty() {
                    self.add_score(hit.len() as u32);
                    crate::runtime::sfx::play(&mut self.audio, crate::runtime::sfx::Sfx::Pickup);
                    for i in hit {
                        let d = self.scene.objects[i].respawn_delay;
                        if d > 0.0 {
                            self.respawn_queue.push((i, now + d));
                        }
                    }
                }
            }
            // Ramassage d'arme par contact (cf. `WeaponPickup`, donjon roguelike) :
            // équipe le nouveau profil sur le joueur et score +1, comme une pièce —
            // mais **natif** (pas un script Lua, qui ne peut pas modifier `Controller`).
            if let Some(pi) = self.player_index() {
                let p = self.scene.objects[pi].transform.position;
                if let Some(w) = self.scene.weapon_pickup_at(p, 0.9) {
                    if let Some(ctrl) = self.scene.objects[pi].controller.as_mut() {
                        ctrl.attack_range = w.range;
                        ctrl.attack_cooldown = w.cooldown;
                        ctrl.attack_windup = w.windup;
                        ctrl.attack_mode = w.mode;
                    }
                    self.add_score(1);
                    crate::runtime::sfx::play(&mut self.audio, crate::runtime::sfx::Sfx::Pickup);
                    log::info!(
                        "Arme trouvée : « {} » équipée (portée {:.1} m, recharge {:.2} s, préparation {:.2} s)",
                        w.label,
                        w.range,
                        w.cooldown,
                        w.windup
                    );
                }
            }
            // Ramassage d'objets d'inventaire par contact (cf. `app::inventory`) :
            // potions, clés… rejoignent le sac au lieu d'équiper ou de scorer.
            self.update_item_pickups();
            self.update_attack(dt);
            self.update_dash(dt);
            self.update_network_attacks(dt);
            self.update_network_dash(dt);
            self.update_fireballs(dt);
            // Vie individualisée des joueurs réseau (contact monstre, régénération
            // hors combat) puis soin coopératif — après les dégâts de ce tick, pour
            // qu'un soin ne soit pas aussitôt annulé par un contact déjà résolu
            // (cf. GAMEDESIGN_EN_LIGNE.md §3.1/§3.6).
            self.update_network_health(dt);
            self.update_creature_bite(dt);
            self.update_network_heal(dt);
            self.update_self_heal(dt);
            self.update_network_revive(dt);
            self.update_network_respawn(dt);
            self.update_network_item_pickups();
            // Réapparition des pièces bonus et ennemis dont le délai est écoulé.
            let now = self.time;
            self.process_respawns(now);
            // Mode plateformer 2D à réapparition instantanée : la mort est vérifiée
            // à chaque pas fixe dans `sim_step` (`check_instant_death`), jamais ici.
            let instant_respawn = self.scene.platformer.is_some_and(|p| p.instant_respawn);
            // Défaite : le joueur a touché une zone mortelle (mort instantanée, ex. lave),
            // ou — plateformer 2D — est tombé sous `kill_y` (le vide).
            if !self.lost
                && !instant_respawn
                && let Some(p) = self.player_position()
                && (self.scene.deadly_at(p)
                    || self.scene.platformer.is_some_and(|pl| p.y < pl.kill_y))
            {
                self.lost = true;
                crate::runtime::sfx::play(&mut self.audio, crate::runtime::sfx::Sfx::Lose);
            }
            self.check_ring_outs();
            // Défaite : la vie (dégâts cumulés des ennemis via `damage()`) est tombée à 0.
            // Contrairement aux zones mortelles, les ennemis punissent par usure (dégâts
            // progressifs + régénération hors contact), plus indulgent qu'une mort au tap.
            if !self.lost
                && !instant_respawn
                && let Some(h) = self.hud_health
                && h <= 0.0
            {
                self.lost = true;
                crate::runtime::sfx::play(&mut self.audio, crate::runtime::sfx::Sfx::Lose);
            }
            // Victoire : fige le chrono quand toutes les pièces-objectif sont ramassées.
            if self.win_time.is_none()
                && let Some((c, t)) = self.scene.collectibles()
                && c == t
            {
                self.win_time = Some(self.time);
                crate::runtime::sfx::play(&mut self.audio, crate::runtime::sfx::Sfx::Win);
            }
            // Système de manches (cf. `Combat::wave`) : révèle la manche suivante une
            // fois la courante vidée, ou déclenche la victoire (selon `self.objective`,
            // cf. `update_round`, Phase C `sprint10audit.md`). N'a aucun effet si la
            // scène n'a pas de monstres à manches (self.wave == 0).
            self.update_round(dt);
        }

        // Position réseau du joueur local : appliquée *après* la physique (cf. sa
        // doc) pour ne pas être aussitôt écrasée par `sim_step`, qui recalculerait
        // sinon une position légèrement différente à partir de l'ancienne.
        self.apply_local_network_position();

        // Caméra qui suit le joueur — au niveau frame (lissage visuel), avec le dt réel.
        // Cible légèrement au-dessus du joueur (regarde le buste, voit plus loin devant).
        // Suspendu pendant qu'un outil de navigation caméra (🖐 Main, 🔄 Orbite, 🔍 Loupe)
        // est actif : sinon ce rattrapage écraserait chaque frame le pan/orbite/zoom que
        // `camera.pan`/`orbit`/`zoom_drag` viennent d'appliquer, et la caméra resterait
        // rivée au joueur malgré le glisser de souris.
        if self.scene.camera_follow
            && !self.gizmo_mode.is_nav()
            && let Some(p) = self.camera_focus_position()
        {
            // Forme exponentielle `1 - e^(-k·dt)` plutôt que `k·dt` borné : le taux de
            // rattrapage devient indépendant du framerate (deux frames à 120 Hz lissent
            // exactement comme une à 60 Hz), là où la forme linéaire sur-amortissait à
            // bas FPS et créait de micro-à-coups de caméra sous gigue de frame.
            let t = 1.0 - (-dt * 6.0).exp();
            if self.scene.platformer.is_some_and(|pl| pl.lock_z) {
                // Plateformer 2D : suivi quasi rigide en X (un retard visible donne
                // l'impression que le jeu « lague » quand on court), doux en Y (les
                // sauts ne secouent pas l'écran), et une anticipation dans le sens de
                // la course lissée à part (`camera_ahead`) — sinon chaque départ ou
                // arrêt fait sauter la cible de 3 unités.
                let vx = self
                    .player_index()
                    .and_then(|i| self.physics.as_ref().and_then(|ph| ph.velocity(i)))
                    .map(|v| v.x)
                    .unwrap_or(0.0);
                let wanted = (vx * 0.45).clamp(-3.0, 3.0);
                let ta = 1.0 - (-dt * 2.5).exp();
                self.camera_ahead += (wanted - self.camera_ahead) * ta;
                let goal = p + Vec3::new(self.camera_ahead, PLAYER_CAMERA_HEIGHT_OFFSET, 0.0);
                let tx = 1.0 - (-dt * 18.0).exp();
                let ty = 1.0 - (-dt * 5.0).exp();
                self.camera.target.x += (goal.x - self.camera.target.x) * tx;
                self.camera.target.y += (goal.y - self.camera.target.y) * ty;
                self.camera.target.z = goal.z;
                // Coop : dézoom pour garder les deux joueurs dans le cadre (plafond
                // `COOP_ORTHO_MAX`, au-delà le mur souple retient le meneur), lissé.
                if let Some(gc) = self.scene.game_camera
                    && self.scene.platformer.is_some_and(|pl| pl.coop)
                {
                    let idx = self.player_indices();
                    let base = self.camera_zoom.unwrap_or(gc.ortho_height).max(0.0);
                    let wanted = if idx.len() >= 2 && base > 0.0 {
                        let a = self.scene.objects[idx[0]].transform.position;
                        let b = self.scene.objects[idx[1]].transform.position;
                        let aspect = self.camera.aspect.max(0.1);
                        base.max(((a.x - b.x).abs() + 10.0) / aspect)
                            .max((a.y - b.y).abs() + 6.0)
                            .min(COOP_ORTHO_MAX)
                    } else {
                        base
                    };
                    let tz = 1.0 - (-dt * 4.0).exp();
                    self.camera.ortho_height += (wanted - self.camera.ortho_height) * tz;
                }
            } else {
                self.camera.target = self
                    .camera
                    .target
                    .lerp(p + Vec3::new(0.0, PLAYER_CAMERA_HEIGHT_OFFSET, 0.0), t);
            }
            // Caméra qui pivote derrière l'orientation du joueur, **seulement** pour
            // un personnage équipé d'une arme à distance (`fire_button`, cf. le
            // réticule central de `editor::crosshair`) : sans ce suivi, le réticule
            // (toujours au centre de l'écran) pointe dans la direction de VUE de la
            // caméra, pas celle du TIR (`aim_yaw`, l'orientation du personnage) — les
            // deux divergent dès qu'on tourne en tank (A/D) sans faire pivoter la
            // caméra à la souris, qui n'existe pas au tactile. Repos des
            // autres démos (joystick, plateformes) intentionnellement inchangé : la
            // caméra libre indépendante du personnage y est voulue, pas un défaut.
            if self
                .player_object()
                .and_then(|o| o.controller.as_ref())
                .is_some_and(|c| !c.fire_button.is_empty())
                && let Some(player_yaw) = self
                    .player_object()
                    .map(|o| o.transform.rotation.to_euler(EulerRot::YXZ).0)
            {
                self.camera.yaw = rotate_towards_smooth(self.camera.yaw, player_yaw, 8.0, dt);
            }
            // Tangage caméra au stick droit de la manette (axe vertical) : stick
            // vers le haut = regarder vers le haut (pitch réduit — la caméra
            // descend vers l'horizon). Bornes serrées par rapport à l'orbite
            // libre de l'éditeur : la caméra de jeu ne passe ni sous le sol ni
            // au zénith. Sans manette, `gamepad_pitch` reste à 0 — aucun effet.
            let look = self.input_state.gamepad_pitch;
            if look != 0.0 {
                const GAMEPAD_PITCH_RATE: f32 = 1.6; // rad/s à plein débattement
                self.camera.pitch =
                    (self.camera.pitch - look * GAMEPAD_PITCH_RATE * dt).clamp(0.08, 1.35);
            }
            // Orbite libre du stick droit (axe horizontal) : caméra découplée du
            // personnage (style « action moderne » — stick gauche = déplacement,
            // stick droit = caméra), cumulée chaque frame par-dessus le
            // rattrapage éventuel vers `player_yaw` ci-dessus (visée à l'arme à
            // distance). Sans manette, `gamepad_yaw` reste à 0 — aucun effet.
            //
            // Désactivée pour un personnage en course automatique (`auto_run_speed`,
            // cf. démo « Temple Run ») : `camera_relative_move` interprète le stick
            // gauche selon `camera.yaw` (`AppState::advance_play`), et la voie de ce
            // mode avance toujours en +Z monde fixe — une caméra libre y ferait
            // dériver l'axe gauche/droite perçu par rapport à la voie réelle. La
            // caméra de ce mode reste donc fixe derrière le coureur, comme avant.
            let auto_run = self
                .player_object()
                .and_then(|o| o.controller.as_ref())
                .is_some_and(|c| c.auto_run_speed > 0.0);
            let yaw_look = self.input_state.gamepad_yaw;
            if yaw_look != 0.0 && !auto_run {
                const GAMEPAD_YAW_RATE: f32 = 2.4; // rad/s à plein débattement
                self.camera.yaw -= yaw_look * GAMEPAD_YAW_RATE * dt;
            }
            // Orbite au doigt (moitié droite de l'écran, `PlayerInput::touch_look`,
            // roadmap post-audit UX 2026-09-04, 2.4) : delta en points déjà
            // intégré sur la frame — pas de `dt`. Mêmes bornes de tangage que la
            // manette. Avant, le stick tactile était verrouillé sur l'axe
            // vertical et aucun geste ne tournait la caméra : un joueur
            // Android/iOS avançait en ligne droite.
            // Consommé (remis à zéro) ici : `lib.rs` cumule les deltas des
            // doigts suivis et de la souris capturée entre deux frames
            // (roadmap post-audit UX v2 2026-09-04, 5.1/5.6) — la sensibilité
            // souris est déjà appliquée à la source, le tactile reste à 1.
            let (look_x, look_y) = std::mem::take(&mut self.input_state.touch_look);
            if (look_x != 0.0 || look_y != 0.0) && !auto_run {
                const TOUCH_LOOK_RATE: f32 = 0.006; // rad par point
                self.camera.yaw -= look_x * TOUCH_LOOK_RATE;
                self.camera.pitch =
                    (self.camera.pitch + look_y * TOUCH_LOOK_RATE * 0.6).clamp(0.08, 1.35);
            }
            // Collision de caméra : rapproche la caméra devant tout décor solide
            // entre la cible et l'œil, pour ne jamais traverser un mur quand le
            // joueur passe près d'un obstacle (cf. `update_camera_collision`).
            self.update_camera_collision();
        }
        // Caméra fixe (`Scene::arcade_hud`, démo Rééducation) : aucun geste —
        // manette, doigt, souris, molette — ne tourne ni ne rapproche la scène.
        // La caméra de jeu est réimposée à chaque frame (hors du bloc « suivi du
        // joueur » ci-dessus : ces scènes n'ont pas de personnage joueur), plutôt
        // que chaque source d'orbite filtrée une à une.
        if self.playing
            && self.scene.arcade_hud
            && !self.scene.arcade_free_camera
            && let Some(gc) = self.scene.game_camera
        {
            self.camera.yaw = gc.yaw;
            self.camera.pitch = gc.pitch;
            self.camera.distance = gc.distance_for(self.camera.fovy, self.camera.aspect);
            self.camera.collision_distance = None;
            // Cadre réellement visible au niveau de la cible (unités monde), publié
            // aux scripts : une scène qui place ses cibles peut les garder dans
            // l'image quel que soit l'écran (portrait sur téléphone) — cf. la démo
            // Rééducation (`cam_visible_width` / `cam_visible_height`).
            let visible_h = 2.0 * self.camera.distance * (self.camera.fovy * 0.5).tan();
            self.lua_vars
                .insert("cam_visible_height".into(), f64::from(visible_h));
            self.lua_vars.insert(
                "cam_visible_width".into(),
                f64::from(visible_h * self.camera.aspect),
            );
            if !self.scene.camera_follow {
                self.camera.target = Vec3::from_array(gc.target);
            }
        }
        // Décroissance du flash de dégâts (~0,4 s), au niveau frame comme la caméra.
        if self.fx.damage_flash > 0.0 {
            self.fx.damage_flash = (self.fx.damage_flash - dt * 2.5).max(0.0);
        }
        // Décroissance du recul caméra (~0,25 s, plus rapide que le flash : une
        // secousse qui traîne gênerait la visée du joueur en combat rapproché).
        if self.fx.camera_shake > 0.0 {
            self.fx.camera_shake = (self.fx.camera_shake - dt * 4.0).max(0.0);
        }
        // Décroissance de la bannière « allié à terre » (~1,3 s : assez pour se
        // lire, conforme à GDD §16.3 « les bannières d'événement durent < 2 s »).
        if self.fx.ally_down_flash > 0.0 {
            self.fx.ally_down_flash = (self.fx.ally_down_flash - dt * 0.75).max(0.0);
        }
        // Décroissance de la bannière de vague (Phase H, Sprint 2, ~2,5 s : un
        // peu plus longue que `ally_down_flash`, moins urgente à lire).
        if self.fx.wave_banner_flash > 0.0 {
            self.fx.wave_banner_flash = (self.fx.wave_banner_flash - dt * 0.4).max(0.0);
        }
        // Décroissance de la bannière « palier atteint » (~3,3 s : la plus
        // longue des bannières — un déblocage de compte est rare et festif,
        // GDD §8.2, il mérite d'être lu jusqu'au bout).
        if self.fx.palier_flash > 0.0 {
            self.fx.palier_flash = (self.fx.palier_flash - dt * 0.3).max(0.0);
        }
        // Décroissance de l'effet d'attaque (~0,33 s) : rétrécit l'ancre `is_attack_fx`
        // jusqu'à disparition, puis la remasque pour ne pas polluer le prochain coup.
        if self.fx.attack_flash > 0.0 {
            self.fx.attack_flash = (self.fx.attack_flash - dt * 3.0).max(0.0);
            if let Some(fx) = self.attack_fx_index()
                && let Some(o) = self.scene.objects.get_mut(fx)
            {
                if self.fx.attack_flash <= 0.0 {
                    o.visible = false;
                } else {
                    o.transform.scale = Vec3::splat(0.25 + 0.95 * self.fx.attack_flash);
                }
            }
        }
    }

    /// Fait réapparaître les objets de `respawn_queue` dont le délai est écoulé
    /// (pièces bonus, ennemis à `respawn_delay > 0`). Un ennemi qui revient est
    /// remis à ses PV d'origine (`Combat::max_hp`, capturés au premier coup reçu,
    /// cf. `Scene::damage_attackable_by`) : sans cette restauration, un ennemi à
    /// plusieurs PV réapparaîtrait avec hp=0 — « déjà vaincu », re-masqué au
    /// premier coup suivant sans jamais encaisser sa barre de vie.
    fn process_respawns(&mut self, now: f32) {
        self.respawn_queue.retain(|&(i, at)| {
            if now >= at {
                if let Some(o) = self.scene.objects.get_mut(i) {
                    o.visible = true;
                    if let Some(c) = &mut o.combat
                        && c.max_hp > 0
                    {
                        c.hp = c.max_hp;
                        c.ranged_dmg_carry = 0.0;
                    }
                }
                false
            } else {
                true
            }
        });
    }

    /// Déplace la caméra d'orbite comme une caméra libre (« vol libre »/noclip) :
    /// flèches = avance/recul/strafe relatifs à la vue (même mapping que
    /// `camera_relative_move`, réutilisé pour le joueur), Espace/C = monte/descend.
    /// Translate `target` (donc `eye()`, qui en dérive à distance/angle constants) :
    /// aucune collision, aucune limite — but assumé (« aller où on veut », survoler
    /// toute la carte pour repérer un décor sans passer par Play). Cf. `fly_cam`.
    fn update_fly_cam(&mut self, dt: f32) {
        const FLY_SPEED: f32 = 12.0;
        /// Maj tenue (`fly_boost`) : traverser une grande carte sans attendre —
        /// même convention que la caméra de scène d'Unity/Godot.
        const BOOST: f32 = 3.0;
        let (mx, my) = clamp_move_vector(self.input_state.key_move.0, self.input_state.key_move.1);
        let (wx, wz) = camera_relative_move(mx, my, self.camera.yaw);
        let wy = self.input_state.fly_vertical.clamp(-1.0, 1.0);
        let speed = if self.fly_boost {
            FLY_SPEED * BOOST
        } else {
            FLY_SPEED
        };
        self.camera.target += Vec3::new(wx, wy, wz) * speed * dt;
    }

    /// Un pas de simulation à **dt fixe** : scripts Lua, actions au tap, pilotage des
    /// objets pilotables et pas de physique. Appelé 0..N fois par frame (cf. `advance_play`).
    pub(super) fn sim_step(&mut self, dt: f32) {
        let step_started = crate::time_compat::Instant::now();
        self.sim_step_inner(dt);
        // Diagnostic des saccades (plateformer 2D, surtout sur le web) : un pas
        // fixe qui dépasse la moitié d'une frame à 60 Hz est journalisé avec sa
        // répartition scripts / physique — au plus une ligne par seconde.
        let ms = step_started.elapsed().as_secs_f32() * 1000.0;
        if ms > 8.0 && self.scene.platformer.is_some() {
            let now = crate::time_compat::Instant::now();
            if self
                .perf
                .last_slow_step_log
                .is_none_or(|t| now.duration_since(t).as_secs_f32() > 1.0)
            {
                self.perf.last_slow_step_log = Some(now);
                log::warn!(
                    "Pas de simulation lent : {ms:.1} ms (scripts {:.1} ms, physique {:.1} ms, {} objets)",
                    self.perf.sim_scripts_ms,
                    self.perf.sim_physics_ms,
                    self.scene.objects.len()
                );
            }
        }
    }

    fn sim_step_inner(&mut self, dt: f32) {
        // 1. scripts
        self.time += dt;
        // HerRoad : voiture, règles de course et HUD (no-op hors de la démo).
        self.race_step(dt);
        let time = self.time;
        // Marqueurs temporels : accumulés ici, délivrés aux scripts **ce
        // même tick** (fusionnés dans `events_in` plus bas) — contrairement aux
        // événements de gameplay (`game_events`) qui attendent le tick suivant pour
        // rester indépendants de l'ordre des scripts, cette boucle-ci s'exécute
        // entièrement avant qu'aucun script ne tourne : aucune ambiguïté d'ordre à éviter.
        let anim_notify_events = advance_animation_clips(&mut self.scene, dt);
        self.apply_ability_animations(dt);
        self.update_network_ability_animations(dt);
        self.update_label_hit_flashes(dt);
        // Zones de déclenchement : objets `trigger` visibles dont l'AABB monde touche
        // celui du joueur. Test d'*intersection* de volumes (et non « centre du joueur
        // dans la zone ») : quand la zone est un ennemi doté d'un corps physique, les
        // colliders empêchent le centre du joueur d'entrer dans son AABB — le contact
        // doit suffire pour qu'un monstre au corps-à-corps puisse mordre. `visible`
        // exclut les ennemis vaincus (masqués par l'attaque, cf. `Scene::attack_at`) :
        // un ennemi caché ne doit plus pouvoir infliger de dégâts.
        // Coop : une zone est déclenchée par l'un **ou** l'autre des joueurs locaux.
        let mut player_ids = self.player_indices();
        if player_ids.is_empty() {
            player_ids.extend(self.player_index());
        }
        let mut triggered: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for &pi in &player_ids {
            let player = &self.scene.objects[pi];
            triggered.extend(
                self.scene
                    .objects
                    .iter()
                    .enumerate()
                    .filter(|(i, o)| {
                        *i != pi
                            && o.trigger
                            && o.visible
                            && self.scene.world_aabb_intersects(o, player)
                    })
                    .map(|(i, _)| i),
            );
        }
        let scripts_started = crate::time_compat::Instant::now();
        let outcome = self.run_object_scripts(dt, time, &triggered, anim_notify_events);
        self.perf.sim_scripts_ms = scripts_started.elapsed().as_secs_f32() * 1000.0;
        self.apply_script_outcomes(outcome);

        // Particules (Sprint 132) : émetteurs posés sur des objets + rafales
        // ponctuelles (couplage `wind()` ci-dessus, ou script `particles(...)`) —
        // avancé en temps de simulation comme le reste de ce pas fixe, jamais en
        // temps de rendu (cf. doc du sprint).
        self.particles.update(dt, &self.scene);

        // Attaques à distance des créatures (cf. `creature_attack.rs`) : gèle
        // position/animation de celles en train de viser (annule le déplacement
        // que leur script de patrouille vient de calculer ci-dessus), et fait
        // voler/impacter leurs projectiles — doit tourner avant la physique
        // ci-dessous pour que les positions gelées soient celles réellement
        // vues par `Physics::resolve_scripted_moves`/le rendu ce tick.
        self.update_creature_ranged_attacks(dt, time);
        // Boss de fin de parcours de la démo Rivière (cf. `app::boss`) : même
        // ordre que l'appel ci-dessus (gèle sa position avant la physique).
        // No-op (retour anticipé) tant que la scène courante n'a pas de boss.
        self.update_boss(dt, time);
        // Second boss de fin de parcours (cf. `app::boss2`) : même ordre et
        // même no-op tant que la scène courante n'a pas ce boss.
        self.update_boss2(dt, time);

        // 2. physique (écrase les poses des corps dynamiques)
        // Cibles de poursuite pour l'IA (`AiChaser`, cf. plus bas) : en solo, le
        // seul joueur local ; en réseau, **chaque** joueur réseau **vivant**
        // (GAMEDESIGN_EN_LIGNE.md §3.2 — avant ce correctif, un monstre ne
        // poursuivait jamais que le premier joueur à avoir rejoint, `self.
        // player_position()` désignant sur le serveur headless le premier objet
        // visible piloté trouvé, donc le joueur 1, jamais le 2e+ quelle que soit
        // sa proximité). `player_position()` reste utilisé tel quel en solo (pas
        // de joueurs réseau) : aucun changement de comportement pour ce cas.
        // Mode Escorte (Sprint 7, `sprint10audit.md`) : « les créatures ciblent le
        // convoi en priorité » (GDD §4) — implémenté comme cible **exclusive** tant
        // qu'il est vivant, plutôt qu'une simple entrée de plus dans la liste (où le
        // choix « au plus proche », ci-dessous, ne le préférerait aux joueurs que
        // par hasard de distance). Convoi détruit ou scène sans convoi ⇒ retombe sur
        // les joueurs, pour ne pas geler les chasseurs sans cible.
        let convoy_target = (self.objective == crate::app::multiplayer::RoundObjective::Escorte)
            .then(|| {
                self.scene
                    .objects
                    .iter()
                    .find(|o| o.convoy.is_some() && o.visible)
                    .map(|o| o.transform.position)
            })
            .flatten();
        let candidate_targets: Vec<Vec3> = if let Some(convoy) = convoy_target {
            vec![convoy]
        } else if self.network.network_players.is_empty() {
            self.player_position().into_iter().collect()
        } else {
            self.network
                .network_players
                .iter()
                .filter(|(id, _)| self.network.network_health.get(id).copied().unwrap_or(1.0) > 0.0)
                .filter_map(|(_, &idx)| self.scene.objects.get(idx))
                .filter(|o| o.visible)
                .map(|o| o.transform.position)
                .collect()
        };
        // Créatures scriptées inéligibles à la chasse CE tick (chantier 4.1,
        // audit 2026-07-20) — calculé AVANT l'emprunt `&mut self.physics` (les
        // prédicats empruntent `self` entier) :
        // - visée gelée (`creature_is_aim_frozen`) : le gel tourne avant ce
        //   bloc et serait annulé par un pas de chasse ;
        // - créature dont la simulation appartient au serveur (client en
        //   ligne) : des pas de chasse locaux se battraient avec les
        //   snapshots — même garde que la boucle de scripts ; le fallback
        //   2,5 s réactive la chasse locale si le serveur se tait.
        let chase_blocked: Vec<usize> = {
            let online = self.is_online_client();
            let now = Instant::now();
            self.scene
                .objects
                .iter()
                .enumerate()
                .filter(|(idx, o)| {
                    o.ai_chaser.is_some()
                        && (self.creature_is_aim_frozen(*idx)
                            || self.boss_is_frozen(*idx)
                            || self.boss2_is_frozen(*idx)
                            || (online
                                && o.controller.is_none()
                                && o.combat.as_ref().is_some_and(|c| c.attackable)
                                && creature_is_server_synced(
                                    self.net_conn.net_creature_last_snapshot.get(idx).copied(),
                                    now,
                                    CREATURE_SNAPSHOT_TIMEOUT,
                                )))
                })
                .map(|(idx, _)| idx)
                .collect()
        };
        if let Some(phys) = &mut self.physics {
            // Plateformer 2D : les plateformes mobiles (corps scriptés) sont
            // résolues AVANT le joueur, pour que `control_kinematic` emporte le
            // joueur du déplacement de CE pas (cf. `Physics::scripted_delta`) —
            // sinon un pas de retard, visible comme une pénétration/décollement à
            // chaque changement de direction. Les requêtes voient de toute façon
            // les positions d'avant-pas (`set_next_kinematic_translation` ne
            // s'applique qu'au `step`) : l'ordre n'a pas d'autre effet.
            // Chronomètre « physique » : tout le bloc (pilotage joueurs/IA,
            // corps scriptés, pas rapier), plus seulement `step` — la
            // résolution des corps scriptés (`resolve_scripted_moves`), ~15 ms
            // par image dans Rivière avant sa mise au repos, restait invisible
            // de cette mesure (constaté le 24 septembre 2026, phase 2 VR).
            let phys_started = crate::time_compat::Instant::now();
            let scripted_first = self.scene.platformer.is_some();
            if scripted_first {
                phys.resolve_scripted_moves(dt, &mut self.scene);
            }
            let coop = self.scene.platformer.is_some_and(|p| p.coop);
            let freeze = coop && self.pending_respawn.is_some();
            // Laisse (coop) : écart maximal entre les deux joueurs, cf. `COOP_MAX_GAP`.
            let leash = coop.then_some(COOP_MAX_GAP);
            let (player_facing, player_anim, any_jump) = drive_local_and_networked_players(
                phys,
                &self.scene,
                &self.network,
                &self.input_state,
                &self.input_state2,
                coop,
                freeze,
                leash,
                self.camera.yaw,
                dt,
            );
            // Pilotage des « chasseurs » IA (cf. `AiChaser`) : direction directe vers la
            // position courante du joueur, recalculée chaque frame — une vraie poursuite
            // réactive (jeu local vs IA), pas une trajectoire fixe scriptée à l'avance.
            chase_and_patrol_ai_creatures(
                phys,
                &mut self.scene,
                &self.sim_poses.sim_curr_poses,
                &candidate_targets,
                &chase_blocked,
                !self.network.network_players.is_empty(),
                &mut self.furtive_awake,
                &mut self.audio,
                dt,
            );
            // Recul (knockback, cf. `AppState::stagger`) : appliqué en dernier, après le
            // pilotage joystick/IA ci-dessus, pour qu'un coup encaissé cette frame ne soit
            // pas immédiatement écrasé par la vitesse que le joystick ou la poursuite
            // viennent de recalculer.
            let scene = &mut self.scene;
            let prev_poses = &self.sim_poses.sim_curr_poses;
            self.attack.stagger.retain_mut(|(idx, vel, remaining)| {
                if phys.is_scripted_body(*idx) {
                    // Recul d'un corps scripté (chantier 4.1) : `control`
                    // ignore la liste `scripted` — le knockback était un no-op
                    // physique sur ces créatures. On écrase la cible (chasse
                    // ou patrouille) écrite plus haut, ancrée sur la position
                    // réelle du pas précédent (même principe que la chasse) ;
                    // `resolve_scripted_moves` fait glisser le recul le long
                    // des murs au lieu de traverser.
                    if let Some(obj) = scene.objects.get_mut(*idx) {
                        let base = prev_poses
                            .get(*idx)
                            .map(|p| p.0)
                            .unwrap_or(obj.transform.position);
                        obj.transform.position = Vec3::new(
                            base.x + vel.x * dt,
                            obj.transform.position.y,
                            base.z + vel.z * dt,
                        );
                    }
                } else {
                    phys.control(*idx, vel.x, vel.z, false, 0.0, 0.0, dt);
                }
                *remaining -= dt;
                *remaining > 0.0
            });
            // Objets scriptés à collisions (`PhysicsKind::Kinematic`) : le
            // déplacement que leurs scripts viennent d'écrire (boucle 1. plus
            // haut) est résolu contre le monde (murs, objets fixes, joueur) —
            // la position réellement atteinte est réécrite dans la scène.
            if !scripted_first {
                phys.resolve_scripted_moves(dt, &mut self.scene);
            }
            phys.step(dt, &mut self.scene);
            self.perf.sim_physics_ms = phys_started.elapsed().as_secs_f32() * 1000.0;
            // Plateformer 2D : le joueur est ramené sur le plan de jeu après le pas
            // (une bousculade ou une pente latérale pourrait sinon le faire dériver
            // en profondeur, invisible de côté mais fatal aux sauts calibrés).
            if let Some(pl) = self.scene.platformer
                && pl.lock_z
            {
                // Tous les joueurs locaux (coop compris).
                for idx in 0..self.scene.objects.len() {
                    let o = &mut self.scene.objects[idx];
                    if o.controller.as_ref().is_some_and(|c| c.input)
                        && (o.transform.position.z - pl.plane_z).abs() > 1e-4
                    {
                        o.transform.position.z = pl.plane_z;
                        phys.set_position(idx, o.transform.position);
                    }
                }
            }
            // Les créatures en pleine visée suivent la position réellement
            // atteinte (bousculades comprises), cf. `refresh_frozen_anchors`.
            self.refresh_frozen_anchors();
            self.refresh_boss_frozen_anchor();
            self.refresh_boss2_frozen_anchor();
            // Cf. la note plus haut : appliqué après `step` pour ne jamais passer par
            // le corps rigide, qui écraserait sinon (et déstabiliserait) cette valeur.
            for (idx, yaw) in player_facing {
                if let Some(obj) = self.scene.objects.get_mut(idx) {
                    obj.transform.rotation = Quat::from_rotation_y(yaw);
                }
            }
            for (idx, moving) in player_anim {
                // Clip de capacité posé ce tick : il joue en entier, cf.
                // `ability_anim_locked`.
                if self.ability_anim_locked.contains(&idx) {
                    continue;
                }
                if let Some(anim) = self
                    .scene
                    .objects
                    .get_mut(idx)
                    .and_then(|o| o.animation.as_mut())
                {
                    anim.set_clip(if moving { "Walk" } else { "Idle" });
                }
            }
            if any_jump {
                crate::runtime::sfx::play(&mut self.audio, crate::runtime::sfx::Sfx::Jump);
            }
        }

        // Plateformer 2D : chrono de partie (ne repart pas à zéro à chaque mort)
        // et mort instantanée + réapparition, à pas fixe (cf. sa doc).
        if self.scene.platformer.is_some() && self.win_time.is_none() {
            self.run_time += dt;
        }
        self.check_instant_death(dt);

        // Instantané de fin de pas pour l'interpolation de rendu (cf. `advance_play`) :
        // l'ancien « courant » devient le « précédent », puis on capture les poses
        // fraîches de ce pas — physique **et** scripts (plateformes animées, pièces
        // qui tournent… tout ce qui bouge à pas fixe profite du lissage).
        std::mem::swap(
            &mut self.sim_poses.sim_prev_poses,
            &mut self.sim_poses.sim_curr_poses,
        );
        self.sim_poses.sim_curr_poses.clear();
        self.sim_poses
            .sim_curr_poses
            .extend(self.scene.objects.iter().map(|o| {
                (
                    o.transform.position,
                    o.transform.rotation,
                    o.transform.scale,
                )
            }));
    }

    /// Durée (s) minimale d'affichage des clips `Attack`/`Cast` après un
    /// appui (cf. `PlayerAttackState::swing_anim_remaining`) — de l'ordre du
    /// clip lui-même (`creature_ronde.glb`, ~0,5 s), assez pour être lu comme
    /// un vrai coup, pas assez pour retarder la locomotion qui suit.
    pub(super) const ABILITY_ANIM_SECONDS: f32 = 0.45;

    /// Anime le(s) joueur(s) local(aux) selon la capacité tenue (kit 1-2-3-4,
    /// `Scene::ability_bar`, roadmap 14 septembre 2026) : purement visuel — la
    /// mécanique (dégâts, cooldowns, réduction de dégâts du bouclier) reste
    /// entièrement gérée par `update_attack`/`app::health`/`app::input`, cette
    /// fonction ne fait que forcer le clip affiché par-dessus la locomotion
    /// qu'`advance_animation_clips` vient de poser juste avant dans
    /// `sim_step_inner`. Priorité bouclier > attaque en préparation/en vol >
    /// sort > ruée si plusieurs touches sont tenues à la fois.
    ///
    /// Ne remet `AnimationState::time` à 0 qu'au **front montant** (quand
    /// `player_ability_anim` change) : `apply_locomotion` (appelé juste avant,
    /// à l'intérieur d'`advance_animation_clips`) réécrit `clip`/`time` à
    /// *chaque* tick à partir de la vitesse mesurée, donc si cette fonction
    /// réinitialisait `time` à chaque tick tant que la touche reste enfoncée,
    /// le clip resterait figé sur sa première image au lieu de jouer — l'appui
    /// dure presque toujours plusieurs pas de simulation (préparation d'attaque,
    /// bouclier/ruée tenus).
    ///
    /// **Correction 14 septembre 2026** (« 1-2-3 ne font rien de visible » en
    /// multijoueur) : deux bugs corrigés ensemble.
    /// 1. `attacking` se basait uniquement sur `attack.attack_charge`/
    ///    `attack_projectile`, deux états **solo** posés par `update_attack` —
    ///    qui ne fait jamais rien une fois connecté (`player_object()` renvoie
    ///    `None`, le gabarit local étant masqué au profit d'un fantôme
    ///    réseau, cf. `spawn_network_player`). Résultat : la touche 1
    ///    (mêlée) ne déclenchait jamais le clip « Attack » en ligne. On lit
    ///    directement `input_state.attack` à la place (vrai en solo comme en
    ///    ligne tant que la touche/le bouton est tenu — couvre aussi le cas
    ///    solo où l'appui n'aboutit à aucune préparation, ex. rien à portée).
    /// 2. La boucle ne visait que `player_indices()` (mêmes gabarits solo
    ///    masqués une fois en ligne) : sans second chemin, aucune capacité ne
    ///    s'animait jamais pour le joueur local en multijoueur, même une fois
    ///    `attacking` corrigé. On ajoute l'objet du fantôme réseau du joueur
    ///    local (`net_conn.net_player_id` → `network.network_players`) à la
    ///    liste des cibles. Les *autres* joueurs réseau ne sont pas couverts
    ///    ici : leur `input` (bouclier/ruée tenus) n'est connu que du serveur,
    ///    pas diffusé aux autres clients par le `Snapshot` — chantier séparé.
    fn apply_ability_animations(&mut self, dt: f32) {
        self.ability_anim_locked.clear();
        if !self.scene.ability_bar {
            return;
        }
        // Coup/sort/soin : un **appui** (front montant) arme un minuteur
        // dédié (`swing_anim_remaining`/`cast_anim_remaining`, cf. leur doc
        // dans `PlayerAttackState`) pour que le clip joue en entier même sur
        // une pression brève et sans cible à portée — avant ce correctif
        // (14 septembre 2026 au soir), J/K/1/3 semblaient morts sur le site
        // déployé : quelques images de clip puis retour à `Idle`.
        // Bouton tactile nommé OU touche clavier, même motif que `touch_block`
        // ci-dessous et que `network_client::network_input_msg` : sans ce OR,
        // tenir le bouton tactile Mêlée/Soin sans cible à portée ne déclenchait
        // pas l'anim locale « Attack »/« Cast » (contrairement à la touche
        // clavier équivalente, qui la déclenche toujours) — décalage de parité
        // corrigé le 15 septembre 2026.
        let ctrl = self.player_object().and_then(|p| p.controller.as_ref());
        let touch_attack = ctrl.is_some_and(|c| {
            !c.attack_button.is_empty() && self.input_state.buttons.contains(&c.attack_button)
        });
        let touch_fire = ctrl.is_some_and(|c| {
            !c.fire_button.is_empty() && self.input_state.buttons.contains(&c.fire_button)
        });
        let touch_heal = ctrl.is_some_and(|c| {
            !c.heal_button.is_empty() && self.input_state.buttons.contains(&c.heal_button)
        });
        // Même motif pour le Bouclier (14/15 septembre 2026) : sans ce OR, tenir le
        // bouton tactile Bouclier réduirait déjà les dégâts côté serveur
        // (`network_client::network_input_msg`) sans que l'anim locale « Block » ne
        // se déclenche jamais — décalage visuel trompeur. Calculé ici, avant toute
        // mutation de `self.attack`, pour ne pas prolonger l'emprunt de `ctrl` au-delà
        // de sa dernière lecture (sinon conflit d'emprunt avec les écritures ci-dessous).
        let touch_block = ctrl.is_some_and(|c| {
            !c.block_button.is_empty() && self.input_state.buttons.contains(&c.block_button)
        });
        let attack_down = self.input_state.attack || touch_attack;
        if attack_down && !self.attack.attack_was_down {
            self.attack.swing_anim_remaining = Self::ABILITY_ANIM_SECONDS;
        }
        self.attack.attack_was_down = attack_down;
        let cast_down = self.input_state.fire || self.input_state.heal || touch_fire || touch_heal;
        if cast_down && !self.attack.cast_was_down {
            self.attack.cast_anim_remaining = Self::ABILITY_ANIM_SECONDS;
        }
        self.attack.cast_was_down = cast_down;
        self.attack.swing_anim_remaining = (self.attack.swing_anim_remaining - dt).max(0.0);
        self.attack.cast_anim_remaining = (self.attack.cast_anim_remaining - dt).max(0.0);
        // Roulade (14 septembre 2026) : minuteur dédié, pas l'état brut de la
        // touche — décompté par `combat::update_dash` (qui avance aussi la
        // position pendant le glissement, une seule source de vérité pour ce
        // minuteur), lu ici tel quel.
        let blocking = self.input_state.block || touch_block;
        let attacking = attack_down
            || self.attack.swing_anim_remaining > 0.0
            || self.attack.attack_charge.is_some()
            || self.attack.attack_projectile.is_some();
        let casting = cast_down || self.attack.cast_anim_remaining > 0.0;
        let dashing = self.attack.roll_anim_remaining > 0.0;
        let desired = if blocking {
            Some("Block")
        } else if attacking {
            Some("Attack")
        } else if casting {
            Some("Cast")
        } else if dashing {
            Some("Dash")
        } else {
            None
        };
        let rising_edge = desired.is_some() && desired != self.player_ability_anim;
        self.player_ability_anim = desired;
        let Some(clip) = desired else { return };
        let mut targets = self.player_indices();
        if let Some(id) = self.net_conn.net_player_id
            && let Some(&idx) = self.network.network_players.get(&id)
        {
            targets.push(idx);
        }
        for pi in targets {
            let Some(anim) = self
                .scene
                .objects
                .get_mut(pi)
                .and_then(|o| o.animation.as_mut())
            else {
                continue;
            };
            anim.clip = clip.to_string();
            anim.prev_clip.clear();
            anim.blend = 1.0;
            if rising_edge {
                anim.time = 0.0;
            }
            self.ability_anim_locked.push(pi);
        }
    }

    /// Exécute le script de chaque objet de la scène (natif ou wasm32 selon la
    /// cible) et accumule ce qu'ils ont demandé — extrait tel quel de `sim_step`
    /// (plan de découpage, `docs/plan_decoupage_sim_step_et_render.md`, lot
    /// 3.1.B), aucun changement de comportement. `triggered`/`anim_notify_events`
    /// restent calculés par l'appelant (respectivement zones de déclenchement et
    /// marqueurs d'animation, tous deux réutilisés ailleurs dans `sim_step`) ;
    /// tout le reste (vie régénérée, positions de départ, tags, sortie de zone…)
    /// n'a d'usage que dans cette boucle et est calculé ici.
    fn run_object_scripts(
        &mut self,
        dt: f32,
        time: f32,
        triggered: &std::collections::HashSet<usize>,
        anim_notify_events: Vec<String>,
    ) -> ScriptRunOutcome {
        // Sortie de zone : objets `trigger` qui étaient en contact au tick
        // précédent (`trigger_prev`) et ne le sont plus ce tick-ci — exposé aux scripts
        // via `obj.exited`, symétrique de `obj.triggered`. Calculé avant de remplacer
        // `trigger_prev` par `triggered` (sinon la différence serait toujours vide).
        let exited: std::collections::HashSet<usize> =
            self.trigger_prev.difference(triggered).copied().collect();
        self.trigger_prev = triggered.clone();
        let mut vibrations: Vec<f32> = Vec::new();
        // Sprint 121 : mélanges de réverbération demandés par les scripts ce tick
        // (`reverb(mix)`, typiquement depuis une zone `trigger`) — le dernier appel
        // l'emporte, appliqué après la boucle comme les vibrations.
        let mut reverb_requests: Vec<f32> = Vec::new();
        // Événements de gameplay : ceux émis au tick précédent (scripts ou
        // moteur) sont délivrés à tous les scripts de ce tick, puis jetés ; les `emit()`
        // de ce tick s'accumulent dans `events_out` et seront délivrés au suivant.
        let mut events_in = std::mem::take(&mut self.game_events);
        // Marqueurs d'animation franchis plus haut, livrés ce même tick.
        events_in.extend(anim_notify_events);
        let mut events_out: Vec<String> = Vec::new();
        // Erreurs du tick précédent : sert à ne journaliser qu'un changement de
        // message (cf. `AppState::script_errors`).
        let prev_script_errors = std::mem::take(&mut self.script_errors);
        // Régénération passive de la vie (hors contact) : appliquée avant les scripts pour
        // que les appels `damage()` de cette frame s'appliquent après, sans s'annuler.
        const HEALTH_REGEN_PER_S: f32 = 0.25;
        let mut health = self
            .hud_health
            .map(|h| (h + HEALTH_REGEN_PER_S * dt).min(1.0));
        // Positions de départ (snapshot d'entrée en Play) pour l'action « Respawn ».
        let start_pos: Vec<Vec3> = self
            .play_snapshot
            .iter()
            .map(|o| o.transform.position)
            .collect();
        // `find_tag` : instantané pris **avant** la boucle, pas de vue
        // vivante sur `scene.objects` (déjà emprunté mutable ci-dessous). Un objet
        // masqué ce tick (destroy) ou pas encore spawné n'y figure pas.
        let tagged: Vec<(String, Vec3)> = self
            .scene
            .objects
            .iter()
            .filter(|o| o.visible && !o.tag.is_empty())
            .map(|o| (o.tag.clone(), o.transform.position))
            .collect();
        // Capteurs rapier des zones `trigger` (`Physics::sensor_overlaps`, analyse
        // comparative 2026-09-04) : noms des objets qui recoupent chaque zone au
        // dernier pas de physique — exposés en `obj.overlapped`/`overlap_count`/
        // `overlap_names`. Instantané pris ici pour la même raison que `tagged`.
        let overlap_names: HashMap<usize, Vec<String>> = match self.physics.as_ref() {
            Some(phys) => {
                let mut map: HashMap<usize, Vec<String>> = HashMap::new();
                for (zone, other) in phys.sensor_overlaps() {
                    if let Some(o) = self.scene.objects.get(other) {
                        map.entry(zone).or_default().push(o.name.clone());
                    }
                }
                map
            }
            None => HashMap::new(),
        };
        // Débuts de contact solide (`obj.hit`, instrument `tube()`) survenus
        // depuis la boucle de scripts précédente, côté **chacun** des deux objets :
        // vitesse d'impact la plus forte et noms de ce qui l'a touché.
        let hit_info: HashMap<usize, (f32, Vec<String>)> = match self.physics.as_mut() {
            Some(phys) => {
                let mut map: HashMap<usize, (f32, Vec<String>)> = HashMap::new();
                for (a, b, speed) in phys.take_hits() {
                    for (me, other) in [(a, b), (b, a)] {
                        let Some(o) = self.scene.objects.get(other) else {
                            continue;
                        };
                        let entry = map.entry(me).or_default();
                        entry.0 = entry.0.max(speed);
                        entry.1.push(o.name.clone());
                    }
                }
                map
            }
            None => HashMap::new(),
        };
        // `spawn()`/`obj:destroy()` : accumulés pendant la boucle des
        // scripts, appliqués après — jamais pendant, `scene.objects` est emprunté
        // mutable par l'itération ci-dessous.
        let mut spawn_requests: Vec<(String, Vec3)> = Vec::new();
        // `add_item(kind, n)` : accumulé comme `spawn_requests` — `self.add_item`
        // exige `&mut self` en entier, incompatible avec l'emprunt de
        // `self.scene.objects` actif tout le temps de la boucle ci-dessous (`obj`).
        let mut item_add_requests: Vec<(crate::scene::ItemKind, u32)> = Vec::new();
        // `obj.visible` réécrit par un script : accumulé comme `spawn_requests`
        // (les colliders sont basculés après la boucle, cf. `ScriptRunOutcome`).
        let mut solid_changes: Vec<(usize, bool)> = Vec::new();
        // Global Lua `deaths` (mode plateformer 2D), lu par les deux backends.
        super::script_ctx::set_deaths(self.deaths);
        super::script_ctx::set_death_info(
            &self.rage_death_cause,
            self.rage_death_pos.x,
            self.rage_death_pos.y,
        );
        super::script_ctx::set_coop_info(
            self.scene.platformer.is_some_and(|p| p.coop),
            self.death_player,
            self.deaths_by_slot,
        );
        // Table Lua `pose` (démo Rééducation) : vieillit d'un pas par tick fixe
        // (`pose.ok` retombe à faux sans nouvelle image, cf. `pose::STALE_AFTER_TICKS`).
        self.pose.tick();
        super::script_ctx::set_pose(&self.pose);
        self.hands.tick();
        super::script_ctx::set_hands(&self.hands);
        super::script_ctx::set_vr(self.vr_script);
        // Calculé une fois : `self.scene.objects` est emprunté mutable par
        // l'itération ci-dessous, `is_online_client()` (méthode sur `&self` entier)
        // n'y serait pas appelable.
        let online_client = self.is_online_client();
        let net_check_now = Instant::now();
        // Bouclier tactile (15 septembre 2026) : le global Lua `blocking`
        // (`scripting::run_script`/`run_script_web`, lu par `creature_bite_script`
        // pour réduire les dégâts en solo/côté hôte) lit `input.block` — un booléen
        // clavier/manette brut (cf. `lib.rs::recompute_action_buttons`), sans le OR
        // tactile que `combat`/`simulation::apply_ability_animations` refont chacun
        // eux-mêmes à leur point de lecture. Même motif ici, mais sur une COPIE de
        // `input_state` (calculée une fois, avant l'itération mutable ci-dessous) :
        // écraser `input_state.block` en place romprait l'idiome (il redeviendrait
        // "collant" après un relâchement du doigt tant qu'aucun événement clavier
        // ne le retouche, cf. la doc de `PlayerInput::block`).
        let touch_block = self
            .player_object()
            .and_then(|p| p.controller.as_ref())
            .is_some_and(|ctrl| {
                !ctrl.block_button.is_empty()
                    && self.input_state.buttons.contains(&ctrl.block_button)
            });
        let script_input_owned = (touch_block && !self.input_state.block).then(|| {
            let mut i = self.input_state.clone();
            i.block = true;
            i
        });
        let script_input = script_input_owned.as_ref().unwrap_or(&self.input_state);
        // Plateformer 2D : les scripts des pièges loin du joueur ne tournent pas
        // (rien à y voir ni à y déclencher) — sur le web, l'interpréteur Lua pur
        // Rust coûtait ~12 ms par frame avec les 35 pièges du jeu, d'où des
        // saccades ; avec la coupure, moins de 10 objets scriptés par pas.
        // Coop : un piège dort seulement s'il est loin de **tous** les joueurs.
        let cull_xs: Vec<f32> = self
            .scene
            .platformer
            .filter(|pl| pl.lock_z)
            .map(|_| {
                let idx = self.player_indices();
                if idx.is_empty() {
                    self.player_position()
                        .or(self.checkpoint)
                        .map(|p| p.x)
                        .into_iter()
                        .collect()
                } else {
                    idx.iter()
                        .map(|&i| self.scene.objects[i].transform.position.x)
                        .collect()
                }
            })
            .unwrap_or_default();
        for (idx, obj) in self.scene.objects.iter_mut().enumerate() {
            let just_tapped = self.touch.tapped_obj == Some(idx);
            let touch_started = self.touch.touch_started_obj == Some(idx);
            let touching = self.touch.touched_obj == Some(idx);
            let touch_ended = self.touch.touch_ended_obj == Some(idx);
            // Vibration Feedback : retour haptique quand l'objet est tapé.
            if obj.vibrate_on_tap > 0 && just_tapped {
                vibrations.push(obj.vibrate_on_tap as f32);
            }
            // Action au tap sans script (couleur / masquer / grandir / respawn).
            if just_tapped {
                let start = start_pos
                    .get(idx)
                    .copied()
                    .unwrap_or(obj.transform.position);
                crate::scene::apply_tap_action(obj, start, time);
            }
            // Game feel : les collectibles encore visibles tournent sur eux-mêmes.
            crate::scene::animate_collectible(obj, time);
            if obj.script.trim().is_empty() {
                continue;
            }
            // Tag `attached` : objet qui suit le joueur par script (yeux…) — jamais
            // mis en sommeil, sinon une téléportation le laisserait derrière.
            if !cull_xs.is_empty()
                && obj.controller.is_none()
                && obj.tag != "attached"
                && cull_xs
                    .iter()
                    .all(|px| (obj.transform.position.x - px).abs() > SCRIPT_CULL_DISTANCE)
            {
                continue;
            }
            // Créature synchronisée par le serveur (`Combat::attackable`, cf.
            // `AppState::network_snapshot`/`scene::demos::MMORPG_CREATURES`) : un
            // client connecté ne doit pas dupliquer sa simulation localement (sa
            // patrouille/morsure tourne réellement côté serveur, cf. `is_online_
            // client`), seulement se fier aux `EntityDelta` reçus. En solo et côté
            // serveur (jamais de `net_client`), rien ne change.
            if online_client
                && obj.controller.is_none()
                && obj.combat.as_ref().is_some_and(|c| c.attackable)
                && creature_is_server_synced(
                    self.net_conn.net_creature_last_snapshot.get(&idx).copied(),
                    net_check_now,
                    CREATURE_SNAPSHOT_TIMEOUT,
                )
            {
                continue;
            }
            // `mlua`/`lua-src` ne ciblent pas `wasm32-unknown-unknown` (cf. Cargo.toml,
            // Sprint 114) : sur le web, les scripts tournent sur `scripting_web`
            // (backend `rilua`, Sprint 137) — même contrat que `scripting::run_script`
            // ci-dessous, cf. sa doc pour ce qui diffère en interne.
            #[cfg(target_arch = "wasm32")]
            {
                let key = scripting_web::script_key(&obj.script);
                let func = match self.scripting.script_cache_web.get(&key) {
                    Some(f) => *f,
                    None => match self.scripting.lua_web.load(&obj.script) {
                        Ok(f) => {
                            // Ancrage dans la table `registry` de `rilua` (racine GC) :
                            // sans ça, le cache Rust (`script_cache_web`) garde un
                            // handle invisible du GC, ramassé à la première collecte
                            // complète — cf. la doc d'`anchor_compiled_function`.
                            if let Err(e) = scripting_web::anchor_compiled_function(
                                &mut self.scripting.lua_web,
                                key,
                                f,
                            ) {
                                log::error!("Ancrage GC du script '{}' : {e}", obj.name);
                                continue;
                            }
                            self.scripting.script_cache_web.insert(key, f);
                            f
                        }
                        Err(e) => {
                            let msg = format!("Compilation du script '{}' : {e}", obj.name);
                            if prev_script_errors.get(&idx) != Some(&msg) {
                                log::error!("{msg}");
                            }
                            self.script_errors.insert(idx, msg);
                            continue;
                        }
                    },
                };
                let tapped = self.touch.tapped_obj == Some(idx);
                let mut destroy_requested = false;
                let mut spawns_this_obj: Vec<(String, Vec3)> = Vec::new();
                let mut item_adds_this_obj: Vec<(crate::scene::ItemKind, u32)> = Vec::new();
                super::script_ctx::set_object_visible(obj.visible);
                super::script_ctx::set_object_fx(obj.emissive, obj.opacity);
                super::script_ctx::set_object_hit(hit_info.get(&idx));
                super::script_ctx::set_pose_wanted(super::script_ctx::script_reads_pose(
                    &obj.script,
                ));
                super::script_ctx::set_vr_wanted(super::script_ctx::script_reads_vr(&obj.script));
                if let Err(e) = scripting_web::run_script_web(
                    &mut self.scripting.lua_web,
                    &func,
                    &mut obj.transform,
                    &mut obj.color,
                    &mut obj.animation,
                    dt,
                    time,
                    script_input,
                    tapped,
                    touch_started,
                    touching,
                    touch_ended,
                    triggered.contains(&idx),
                    &events_in,
                    &mut events_out,
                    &tagged,
                    &mut spawns_this_obj,
                    &mut item_adds_this_obj,
                    &mut destroy_requested,
                    &mut self.lua_vars,
                    &mut vibrations,
                    &mut health,
                    &mut self.debug_lines,
                    exited.contains(&idx),
                    self.physics.as_ref(),
                    &mut reverb_requests,
                    overlap_names.get(&idx).map(Vec::as_slice).unwrap_or(&[]),
                ) {
                    let msg = format!("Script '{}' : {e}", obj.name);
                    if prev_script_errors.get(&idx) != Some(&msg) {
                        log::error!("{msg}");
                    }
                    self.script_errors.insert(idx, msg);
                }
                if let Some(v) = super::script_ctx::take_visible()
                    && v != obj.visible
                {
                    obj.visible = v;
                    solid_changes.push((idx, v));
                }
                if let Some((em, op)) = super::script_ctx::take_fx() {
                    obj.emissive = em.clamp(0.0, 8.0);
                    obj.opacity = op.clamp(0.0, 1.0);
                }
                // Directions d'os poussées par `bone()` : remplacent le jeu précédent
                // (vides si le script n'en a pas poussé ce pas — jamais d'override fantôme).
                obj.bone_dirs = super::script_ctx::take_bones().into_iter().collect();
                // Émetteur de particules posé par `particles(...)` (Sprint 132) :
                // contrairement à `bone_dirs`, seulement remplacé si le script l'a
                // appelé ce tick — un émetteur réglé dans l'inspecteur sur un objet
                // par ailleurs scripté n'est jamais écrasé par un script muet sur
                // les particules.
                if let Some(em) = super::script_ctx::take_particle_request() {
                    obj.particle_emitter = Some(em);
                }
                if destroy_requested {
                    obj.visible = false;
                    solid_changes.push((idx, false));
                }
                spawn_requests.extend(spawns_this_obj);
                item_add_requests.extend(item_adds_this_obj);
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                // Récupère (ou compile une seule fois) le chunk associé à cette source.
                let key = scripting::script_key(&obj.script);
                let func = match self.scripting.script_cache.get(&key) {
                    Some(f) => f.clone(),
                    // Chunk nommé d'après l'objet : sans ça, mlua nomme le chunk
                    // d'après le call-site Rust (`src/app/simulation.rs:NNN`) et
                    // les erreurs Lua deviennent illisibles pour l'utilisateur
                    // (Phase C5, sprint.19matin.md) — avec, elles se lisent
                    // « script de « Nom » »:ligne: message ».
                    None => match self
                        .scripting
                        .lua
                        .load(&obj.script)
                        .set_name(format!("script de « {} »", obj.name))
                        // Jamais de bytecode venu d'un fichier de scène (bac à
                        // sable, audit 2026-10-20, 1.5).
                        .set_mode(mlua::ChunkMode::Text)
                        .into_function()
                    {
                        Ok(f) => {
                            self.scripting.script_cache.insert(key, f.clone());
                            f
                        }
                        Err(e) => {
                            let msg = format!("Compilation du script '{}' : {e}", obj.name);
                            if prev_script_errors.get(&idx) != Some(&msg) {
                                log::error!("{msg}");
                            }
                            self.script_errors.insert(idx, msg);
                            continue;
                        }
                    },
                };
                let tapped = self.touch.tapped_obj == Some(idx);
                let mut destroy_requested = false;
                let mut spawns_this_obj: Vec<(String, Vec3)> = Vec::new();
                let mut item_adds_this_obj: Vec<(crate::scene::ItemKind, u32)> = Vec::new();
                super::script_ctx::set_object_visible(obj.visible);
                super::script_ctx::set_object_fx(obj.emissive, obj.opacity);
                super::script_ctx::set_object_hit(hit_info.get(&idx));
                super::script_ctx::set_pose_wanted(super::script_ctx::script_reads_pose(
                    &obj.script,
                ));
                super::script_ctx::set_vr_wanted(super::script_ctx::script_reads_vr(&obj.script));
                let _budget = self.scripting.lua_breakpoints.line_budget();
                if let Err(e) = scripting::run_script(
                    &self.scripting.lua,
                    &func,
                    &mut obj.transform,
                    &mut obj.color,
                    &mut obj.animation,
                    dt,
                    time,
                    script_input,
                    tapped,
                    touch_started,
                    touching,
                    touch_ended,
                    triggered.contains(&idx),
                    &events_in,
                    &mut events_out,
                    &tagged,
                    &mut spawns_this_obj,
                    &mut item_adds_this_obj,
                    &mut destroy_requested,
                    &mut self.lua_vars,
                    &mut vibrations,
                    &mut health,
                    &mut self.debug_lines,
                    exited.contains(&idx),
                    self.physics.as_ref(),
                    &mut reverb_requests,
                    overlap_names.get(&idx).map(Vec::as_slice).unwrap_or(&[]),
                ) {
                    let msg = format!("Script '{}' : {e}", obj.name);
                    if prev_script_errors.get(&idx) != Some(&msg) {
                        log::error!("{msg}");
                    }
                    self.script_errors.insert(idx, msg);
                }
                // `obj.visible` réécrit par le script (mode plateformer 2D : sol qui
                // disparaît, bloc qui apparaît) — réversible, contrairement à `destroy`.
                if let Some(v) = super::script_ctx::take_visible()
                    && v != obj.visible
                {
                    obj.visible = v;
                    solid_changes.push((idx, v));
                }
                if let Some((em, op)) = super::script_ctx::take_fx() {
                    obj.emissive = em.clamp(0.0, 8.0);
                    obj.opacity = op.clamp(0.0, 1.0);
                }
                // Directions d'os poussées par `bone()` : remplacent le jeu précédent
                // (vides si le script n'en a pas poussé ce pas — jamais d'override fantôme).
                obj.bone_dirs = super::script_ctx::take_bones().into_iter().collect();
                // Émetteur de particules posé par `particles(...)` (Sprint 132) :
                // contrairement à `bone_dirs`, seulement remplacé si le script l'a
                // appelé ce tick — un émetteur réglé dans l'inspecteur sur un objet
                // par ailleurs scripté n'est jamais écrasé par un script muet sur
                // les particules.
                if let Some(em) = super::script_ctx::take_particle_request() {
                    obj.particle_emitter = Some(em);
                }
                // `obj:destroy()` : suppression douce, cf. sa doc dans
                // `run_script` — jamais un retrait de `scene.objects`.
                if destroy_requested {
                    obj.visible = false;
                    solid_changes.push((idx, false));
                }
                spawn_requests.extend(spawns_this_obj);
                item_add_requests.extend(item_adds_this_obj);
            }
        }
        ScriptRunOutcome {
            events_out,
            spawn_requests,
            item_add_requests,
            vibrations,
            reverb_requests,
            health,
            solid_changes,
        }
    }

    /// Effet sonore nommé pour `sfx(nom)` côté Lua.
    fn sfx_by_name_impl(name: &str) -> Option<crate::runtime::sfx::Sfx> {
        use crate::runtime::sfx::Sfx;
        Some(match name {
            "jump" => Sfx::Jump,
            "pickup" => Sfx::Pickup,
            "win" => Sfx::Win,
            "lose" => Sfx::Lose,
            "hit" => Sfx::Hit,
            "defeat" => Sfx::Defeat,
            "wave" => Sfx::WaveStart,
            "ally" => Sfx::AllyDown,
            "wake" => Sfx::CreatureWake,
            _ => return None,
        })
    }

    /// Plafond de tombes laissées par `rage_death` (au-delà, le niveau est déjà un
    /// cimetière et chaque objet coûte un draw instancié de plus).
    const MAX_TOMBSTONES: usize = 200;

    /// Durée de la séquence de mort (débris, flash, secousse) avant réapparition.
    const DEATH_PAUSE_S: f32 = 0.45;

    /// Mode plateformer 2D à réapparition instantanée : zone mortelle, chute sous
    /// `kill_y` ou vie à 0 ⇒ `rage_death_start`, puis `rage_respawn` après
    /// `DEATH_PAUSE_S`. Vérifié à chaque **pas fixe** (fin de `sim_step`) et non
    /// par frame comme `lost` : déterministe, identique en temps réel et en pas
    /// simulés (`advance_steps`, pont de pilotage).
    fn check_instant_death(&mut self, dt: f32) {
        let Some(pl) = self.scene.platformer else {
            return;
        };
        if !pl.instant_respawn || self.lost {
            return;
        }
        if let Some(remaining) = self.pending_respawn {
            let remaining = remaining - dt;
            if remaining <= 0.0 {
                self.pending_respawn = None;
                self.rage_respawn();
            } else {
                self.pending_respawn = Some(remaining);
            }
            return;
        }
        // Coop : la mort de l'un ou de l'autre déclenche la même séquence (les deux
        // repartent au point de contrôle, cf. `rage_respawn`).
        for idx in self.player_indices() {
            let p = self.scene.objects[idx].transform.position;
            let dead = self.scene.deadly_at(p)
                || p.y < pl.kill_y
                || self.hud_health.is_some_and(|h| h <= 0.0);
            if dead {
                self.rage_death_start_at(Some(idx), p);
                return;
            }
        }
    }

    /// Début de la séquence de mort : compte, flash, secousse, joueur masqué et
    /// six débris dynamiques projetés depuis sa position — la scène continue de
    /// tourner (les débris volent, les pièges restent en place) pendant
    /// `DEATH_PAUSE_S`, puis `rage_respawn`. Sans cette pause, la mort était
    /// invisible : le joueur réapparaissait dans le même pas que sa chute.
    pub(super) fn rage_death_start(&mut self, p: Vec3) {
        let idx = self.player_index();
        self.rage_death_start_at(idx, p);
    }

    /// `rage_death_start` pour un joueur local donné (coop : celui qui vient de mourir).
    fn rage_death_start_at(&mut self, idx: Option<usize>, p: Vec3) {
        self.deaths = self.deaths.saturating_add(1);
        let slot = idx
            .and_then(|i| self.scene.objects[i].controller.as_ref())
            .map(|c| c.player_slot.min(1) as usize)
            .unwrap_or(0);
        self.deaths_by_slot[slot] = self.deaths_by_slot[slot].saturating_add(1);
        self.death_player = slot as u8 + 1;
        crate::runtime::sfx::play(&mut self.audio, crate::runtime::sfx::Sfx::Hit);
        self.fx.damage_flash = 1.0;
        self.fx.camera_shake = 1.0;
        self.death_pos = Some(p);
        self.rage_death_pos = p;
        // Cause : l'objet mortel touché (son nom), sinon la chute sous `kill_y`,
        // sinon la vie à zéro — lue par les scripts (`death_cause`) pour un
        // message de mort qui parle de ce qui vient d'arriver.
        self.rage_death_cause = self
            .rage_death_cause_override
            .take()
            .or_else(|| {
                self.scene
                    .objects
                    .iter()
                    .filter(|o| o.deadly)
                    .find(|o| self.scene.world_aabb_contains(o, p))
                    .map(|o| o.name.clone())
            })
            .unwrap_or_else(|| {
                if self.scene.platformer.is_some_and(|pl| p.y < pl.kill_y) {
                    "chute".to_string()
                } else {
                    "vie".to_string()
                }
            });
        let color = idx
            .map(|i| self.scene.objects[i].color)
            .unwrap_or([0.0, 0.0, 0.0]);
        if let Some(i) = idx {
            self.scene.objects[i].visible = false;
        }
        // Débris : ajoutés en fin de tableau (indices existants intacts), effacés
        // par la restauration du snapshot à la réapparition.
        const DEBRIS: usize = 6;
        let first = self.scene.objects.len();
        for k in 0..DEBRIS {
            let angle = (k as f32 + 0.5) * std::f32::consts::TAU / DEBRIS as f32;
            let mut transform = crate::scene::Transform::from_pos(
                p + Vec3::new(angle.cos(), angle.sin(), 0.0) * 0.2,
            );
            transform.scale = Vec3::splat(0.18);
            self.scene.objects.push(crate::scene::SceneObject {
                name: "Débris".into(),
                transform,
                mesh: crate::scene::MeshKind::Sphere,
                physics: crate::runtime::physics::PhysicsKind::Dynamic,
                color,
                emissive: 1.0,
                ..Default::default()
            });
        }
        self.physics = Some(crate::runtime::physics::Physics::build(&self.scene));
        if let Some(phys) = self.physics.as_mut() {
            for k in 0..DEBRIS {
                let angle = (k as f32 + 0.5) * std::f32::consts::TAU / DEBRIS as f32;
                let v = Vec3::new(angle.cos() * 4.5, 3.5 + angle.sin().abs() * 4.5, 0.0);
                phys.set_velocity(first + k, v);
            }
        }
        self.pending_respawn = Some(Self::DEATH_PAUSE_S);
    }

    /// Fin de la séquence de mort : relance la scène **tout de suite**
    /// (`restart_game`, qui restaure tous les pièges et efface les débris), pose
    /// la tombe, puis replace le joueur au dernier `checkpoint()` — sans bannière
    /// ni bouton, la boucle « encore une fois » ne doit jamais attendre.
    pub(super) fn rage_respawn(&mut self) {
        // Les zones (gravité, vent, ralentissement) ne survivent pas à une mort :
        // le script de zone les reposera si l'on réapparaît dedans.
        if let Some(phys) = self.physics.as_mut() {
            phys.reset_zones();
        }
        self.zone_slow_until = 0.0;
        // `restart_game` lève la pause (pensé pour le bouton du menu pause) : une
        // mort en pas-à-pas (éditeur en pause, `step`) ne doit pas relancer le
        // temps réel — on restaure l'état de pause tel quel.
        let paused = self.paused;
        // Tombe à l'endroit de la mort (`Platformer2D::tombstones`) : une chute
        // dans le vide la laisse juste sous le niveau du sol, au-dessus du trou.
        let tomb = self
            .scene
            .platformer
            .filter(|pl| pl.tombstones)
            .and_then(|_| self.death_pos.take())
            .filter(|_| {
                self.play_snapshot
                    .iter()
                    .filter(|o| o.name == "Tombe")
                    .count()
                    < Self::MAX_TOMBSTONES
            });
        self.restart_game();
        if let Some(p) = tomb {
            let pos = Vec3::new(p.x, p.y.max(-0.8), p.z);
            let mut transform = crate::scene::Transform::from_pos(pos);
            transform.scale = Vec3::new(0.35, 0.45, 0.35);
            let tomb = crate::scene::SceneObject {
                name: "Tombe".into(),
                transform,
                mesh: crate::scene::MeshKind::Sphere,
                physics: crate::runtime::physics::PhysicsKind::None,
                color: [0.45, 0.45, 0.5],
                emissive: 1.0,
                ..Default::default()
            };
            self.play_snapshot.push(tomb.clone());
            self.scene.objects.push(tomb);
        }
        self.paused = paused;
        if let Some(cp) = self.checkpoint {
            self.place_player(cp);
        }
        // Posés **après** `restart_game`, qui les remet à zéro : la réapparition
        // garde un reste de secousse.
        self.fx.camera_shake = 0.4;
    }

    /// Coop locale à deux (plateformer 2D, `Platformer2D::coop`) : bascule le mode
    /// en cours de partie — le second joueur apparaît (ou disparaît), la partie
    /// repart au point de contrôle, les compteurs par joueur à zéro. Renvoie le
    /// nouvel état ; `false` aussi si la scène n'a pas de mode plateformer.
    pub fn toggle_coop(&mut self) -> bool {
        let Some(pl) = self.scene.platformer.as_mut() else {
            return false;
        };
        pl.coop = !pl.coop;
        let coop = pl.coop;
        for o in self
            .play_snapshot
            .iter_mut()
            .chain(self.scene.objects.iter_mut())
        {
            if let Some(c) = o.controller.as_ref()
                && c.input
                && c.player_slot > 0
            {
                o.visible = coop;
            }
        }
        if self.playing {
            // `restart_game` lève la pause (pensé pour le bouton du menu pause) :
            // depuis le menu pause on reste en pause (le menu affiche le nouvel
            // état), et un pilote en pas-à-pas garde son mode.
            let paused = self.paused;
            self.restart_game();
            self.paused = paused;
            self.deaths_by_slot = [0, 0];
            self.death_player = 0;
            self.pending_respawn = None;
            // Monde « Duo » dédié (`coop_level`) : on y va en activant le mode ; en
            // le quittant depuis ce monde, retour au premier niveau.
            if let Some(pl) = self.scene.platformer {
                let duo_x = pl.coop_level.map(|n| n as f32 * pl.level_spacing);
                if coop && let Some(x) = duo_x {
                    self.checkpoint = Some(Vec3::new(x, PLAYER_START_Y, pl.plane_z));
                } else if !coop
                    && let Some(x) = duo_x
                    && self.checkpoint.is_some_and(|c| c.x >= x - 1.0)
                {
                    self.checkpoint = Some(Vec3::new(0.0, PLAYER_START_Y, pl.plane_z));
                }
            }
            if let Some(cp) = self.checkpoint {
                self.place_player(cp);
            }
        }
        coop
    }

    /// Téléporte le joueur local (transform + corps physique + caméra de suivi).
    /// Sert au `checkpoint` de `rage_death` et à la fonction Lua `teleport(x, y, z)`.
    pub(super) fn place_player(&mut self, pos: Vec3) {
        let coop = self.scene.platformer.is_some_and(|p| p.coop);
        // Coop : les deux joueurs locaux, le second décalé de 0,6 u (ils se
        // traversent, mais superposés on n'en verrait qu'un). Objets masqués
        // compris : après `restart_game` le snapshot les a rendus visibles, et une
        // porte doit emmener les deux. Jamais un joueur réseau.
        let targets: Vec<(usize, Vec3)> = self
            .scene
            .objects
            .iter()
            .enumerate()
            .filter_map(|(i, o)| {
                let c = o.controller.as_ref()?;
                if !(c.input || c.gyro)
                    || (c.player_slot > 0 && !coop)
                    || self.network.network_players.values().any(|&n| n == i)
                {
                    return None;
                }
                Some((i, pos + Vec3::new(0.8 * f32::from(c.player_slot), 0.0, 0.0)))
            })
            .collect();
        let targets = if targets.is_empty() {
            match self.player_index() {
                Some(idx) => vec![(idx, pos)],
                None => return,
            }
        } else {
            targets
        };
        for &(idx, p) in &targets {
            if let Some(o) = self.scene.objects.get_mut(idx) {
                o.transform.position = p;
            }
            if let Some(phys) = self.physics.as_mut() {
                phys.set_position(idx, p);
            }
        }
        // Poses d'interpolation périmées : sans ça, le rendu glisserait le joueur
        // de l'ancienne position à la nouvelle pendant une frame.
        self.sim_poses.sim_prev_poses.clear();
        self.sim_poses.sim_curr_poses.clear();
        if self.scene.camera_follow {
            self.camera.target = pos + Vec3::new(0.0, PLAYER_CAMERA_HEIGHT_OFFSET, 0.0);
        }
    }

    /// Applique ce que `run_object_scripts` a accumulé pendant le tick — extrait
    /// tel quel de `sim_step` (plan de découpage, lot 3.1.C), aucun changement de
    /// comportement.
    fn apply_script_outcomes(&mut self, outcome: ScriptRunOutcome) {
        for (kind, n) in outcome.item_add_requests {
            self.add_item(kind, n);
        }
        // `obj.visible` écrit par un script : bascule des colliders sans
        // reconstruire le monde (cf. `Physics::set_object_solid`).
        if let Some(phys) = self.physics.as_mut() {
            for (idx, solid) in outcome.solid_changes {
                phys.set_object_solid(idx, solid);
            }
        }
        // Événements système (`checkpoint()`/`teleport()` Lua, cf. `script_ctx`) :
        // interceptés ici, jamais livrés aux scripts.
        let mut events_out = outcome.events_out;
        events_out.retain(|e| match super::script_ctx::parse_hud_event(e) {
            Some((id, text)) => {
                self.hud_texts.insert(id.to_string(), text.to_string());
                false
            }
            None => true,
        });
        // `sfx(nom)` / `set_sky(...)` : effets sonores synthétisés et ciel de la
        // scène pilotés par les scripts (mode plateformer 2D : un ciel par monde).
        events_out.retain(|e| match super::script_ctx::parse_sfx_event(e) {
            Some(name) => {
                match AppState::sfx_by_name_impl(name) {
                    Some(s) => crate::runtime::sfx::play(&mut self.audio, s),
                    None => log::warn!("sfx() : effet inconnu « {name} »"),
                }
                false
            }
            None => true,
        });
        // `tube(note, force)` : notes de tube frappé (carillon à billes).
        events_out.retain(
            |e| match super::script_ctx::parse_scalar_list(e, "tube", 2) {
                Some(v) => {
                    crate::runtime::sfx::play_tube(&mut self.audio, v[0], v[1]);
                    false
                }
                None => true,
            },
        );
        // Zones de jeu (plateformer 2D) : `gravity(s)`, `wind(x)`, `slow(f, s)`,
        // `set_camera(h)`, `shake(f)`.
        let run_time = self.run_time;
        // Couplage automatique vent → particules (Sprint 132) : `wind(x)` est un
        // scalaire global (mode plateformer 2D, pas d'objet-zone), donc capturé ici
        // puis consommé **après** la libération de `phys` ci-dessous (une rafale a
        // besoin de `self.player_position()`, incompatible avec l'emprunt mutable de
        // `self.physics` actif pendant la boucle `retain`). Zéro changement de script
        // requis : tout appelant existant/futur de `wind(...)` (RageQuit, Méca) hérite
        // de la traînée visuelle gratuitement — cf. rapport du sprint.
        let mut wind_force: Option<f32> = None;
        if let Some(phys) = self.physics.as_mut() {
            events_out.retain(|e| {
                if let Some(v) = super::script_ctx::parse_scalar_list(e, "gravity", 1) {
                    phys.gravity_scale = v[0].clamp(0.15, 3.0);
                    false
                } else if let Some(v) = super::script_ctx::parse_scalar_list(e, "wind", 1) {
                    let f = v[0].clamp(-12.0, 12.0);
                    phys.wind_x = f;
                    wind_force = Some(f);
                    false
                } else if let Some(v) = super::script_ctx::parse_scalar_list(e, "slow", 2) {
                    phys.speed_scale = v[0].clamp(0.2, 2.0);
                    self.zone_slow_until = run_time + v[1].max(0.0);
                    false
                } else {
                    true
                }
            });
            if self.zone_slow_until > 0.0 && run_time >= self.zone_slow_until {
                phys.speed_scale = 1.0;
                self.zone_slow_until = 0.0;
            }
        }
        // Rafale de traînées de vent (cf. commentaire ci-dessus) : rien tant que
        // `wind()` n'a pas été rappelé ce tick, ou l'a été avec une force nulle
        // (bannière éteinte entre deux rafales) — pas de joueur solo/local trouvé
        // (mode headless sans joueur) ⇒ pas de position où faire naître les
        // particules, silencieusement ignoré.
        if let Some(force) = wind_force
            && force.abs() > 0.01
            && let Some(player_pos) = self.player_position()
        {
            let mag = force.abs();
            let cfg = crate::runtime::particles::ParticleEmitter {
                enabled: true,
                rate: 0.0, // non utilisé par `spawn_burst`
                lifetime_min: 0.25,
                lifetime_max: 0.6,
                speed_min: mag * 0.6,
                speed_max: mag * 1.3,
                direction: [force.signum(), 0.3, 0.0],
                spread: 0.5,
                size_min: 0.03,
                size_max: 0.09,
                color: [0.85, 0.92, 1.0],
                start_alpha: 0.55,
                gravity: 0.0,
                drag: 0.5,
            };
            let count = (mag * 1.5).round().max(1.0) as u32;
            self.particles
                .spawn_burst(player_pos + Vec3::new(0.0, 0.4, 0.0), count, &cfg);
        }
        events_out.retain(|e| {
            if let Some(v) = super::script_ctx::parse_scalar_list(e, "camera", 1) {
                self.camera_zoom = (v[0] > 0.0).then_some(v[0].clamp(6.0, 30.0));
                false
            } else if let Some(v) = super::script_ctx::parse_scalar_list(e, "shake", 1) {
                self.fx.camera_shake = self.fx.camera_shake.max(v[0].clamp(0.0, 1.0));
                false
            } else {
                true
            }
        });
        // `restart()` : rejouer le niveau (bouton tactile « Rejouer »).
        events_out.retain(|e| {
            if e == "sys:restart" {
                self.restart_level();
                false
            } else {
                true
            }
        });
        // Lumière pilotée par les scripts : `set_light` (8 lumières ponctuelles,
        // portée 0 = éteinte), `set_ambient`, `set_fx` (bloom, brouillard).
        events_out.retain(|e| match super::script_ctx::parse_light_event(e) {
            Some((i, v)) if i < crate::scene::MAX_POINT_LIGHTS => {
                let lights = &mut self.scene.point_lights;
                while lights.len() <= i {
                    lights.push(crate::scene::PointLight {
                        position: [0.0; 3],
                        color: [1.0; 3],
                        intensity: 0.0,
                        range: 0.0,
                        spot_dir: [0.0, -1.0, 0.0],
                        spot_angle: 0.0,
                    });
                }
                let l = &mut lights[i];
                l.position = [v[0], v[1], v[2]];
                l.color = [v[3], v[4], v[5]];
                l.intensity = v[6].max(0.0);
                l.range = v[7].max(0.0);
                false
            }
            Some(_) => false,
            None => true,
        });
        events_out.retain(
            |e| match super::script_ctx::parse_scalar_list(e, "ambient", 1) {
                Some(v) => {
                    self.scene.light.ambient = v[0].clamp(0.0, 2.0);
                    false
                }
                None => true,
            },
        );
        events_out.retain(|e| match super::script_ctx::parse_scalar_list(e, "fx", 5) {
            Some(v) => {
                self.scene.sky.bloom_intensity = v[0].clamp(0.0, 2.0);
                self.scene.sky.fog_density = v[1].clamp(0.0, 1.0);
                self.scene.sky.fog_color = [v[2], v[3], v[4]];
                false
            }
            None => true,
        });
        events_out.retain(|e| match super::script_ctx::parse_sky_event(e) {
            Some((horizon, zenith)) => {
                self.scene.sky.horizon_color = horizon;
                self.scene.sky.zenith_color = zenith;
                self.scene.sky.fog_color = zenith;
                false
            }
            None => true,
        });
        events_out.retain(|e| match super::script_ctx::parse_sys_event(e) {
            Some(("checkpoint", p)) => {
                self.checkpoint = Some(Vec3::from_array(p));
                false
            }
            Some(("teleport", p)) => {
                self.place_player(Vec3::from_array(p));
                false
            }
            Some(_) => {
                log::warn!("Événement système inconnu ignoré : {e}");
                false
            }
            None => true,
        });
        // Les événements émis pendant ce tick seront délivrés au suivant (cf. la doc de
        // `game_events` — le décalage rend l'ordre des scripts dans la boucle indifférent).
        self.game_events = events_out;
        // `spawn()` : appliqué maintenant que `scene.objects` n'est plus
        // emprunté — ajout en fin de tableau (jamais d'insertion/retrait ailleurs),
        // les indices existants (réseau, undo, IA) restent donc valides. Physique
        // reconstruite une seule fois si des objets ont réellement été ajoutés (coûte
        // cher, cf. le même garde-fou dans `spawn_network_player`).
        if !outcome.spawn_requests.is_empty() {
            for (prefab_ref, pos) in outcome.spawn_requests {
                let name = format!("Spawn {}", self.scene.objects.len());
                if let Some(obj) = crate::scene::Scene::instantiate_prefab(&prefab_ref, name, pos) {
                    self.scene.objects.push(obj);
                } else {
                    log::error!("spawn() : prefab introuvable ou invalide ({prefab_ref})");
                }
            }
            self.physics = Some(crate::runtime::physics::Physics::build(&self.scene));
        }
        // Détecte un coup encaissé (vie en baisse) pour le retour visuel/sonore (vignette
        // rouge + bip) : déclenché une fois par « coup », pas en continu tant que le
        // contact dure (sinon le son saturerait pendant qu'un ennemi colle au joueur).
        let mut next_health = outcome.health;
        if let (Some(prev), Some(cur)) = (self.hud_health, next_health)
            && cur < prev - 1e-4
        {
            if self.play_grace > 0.0 {
                // Grâce d'apparition (roadmap v2 0.1 bis) : les morsures
                // scriptées (`damage()`) sont ignorées le temps de voir venir.
                next_health = Some(prev);
            } else {
                self.fx.damage_flash = 1.0;
                self.fx.camera_shake = 1.0;
                crate::runtime::sfx::play(&mut self.audio, crate::runtime::sfx::Sfx::Hit);
            }
        }
        self.hud_health = next_health;
        // Le tap n'est exposé qu'une frame.
        self.touch.tapped_obj = None;
        self.touch.touch_started_obj = None;
        self.touch.touch_ended_obj = None;
        // Retour haptique demandé par les scripts (natif sur mobile, log sur desktop).
        for ms in outcome.vibrations {
            crate::runtime::vibrate(ms);
        }
        // Réverbération demandée par les scripts ce tick (Sprint 121) — dernier
        // appel gagnant, transition douce (0,5 s) plutôt qu'un changement abrupt.
        if let Some(&mix) = outcome.reverb_requests.last() {
            self.audio.set_reverb_mix(mix, 0.5);
        }
    }

    /// Réécrit dans la scène les poses **exactes** du dernier pas de simulation,
    /// annulant le mélange visuel de `blend_render_poses` — à appeler avant de
    /// simuler de nouveaux pas. Sans effet si les instantanés ne correspondent pas
    /// (objets ajoutés/retirés depuis : le prochain `sim_step` resynchronise).
    ///
    /// Un objet dont le transform a été **modifié de l'extérieur** depuis le dernier
    /// mélange (réconciliation réseau, effet d'attaque à la frame, test, futur gizmo
    /// d'édition en Play…) n'est pas restauré : sa nouvelle pose est l'intention de
    /// celui qui l'a écrite, pas un artefact de mélange à annuler — la restaurer la
    /// ramènerait en arrière et l'écriture externe ne « prendrait » jamais.
    pub(super) fn restore_sim_poses(&mut self) {
        let n = self.scene.objects.len();
        if self.sim_poses.sim_curr_poses.len() != n || self.sim_poses.sim_render_poses.len() != n {
            return;
        }
        let ghosts = self.remote_player_scene_indices();
        for (i, obj) in self.scene.objects.iter_mut().enumerate() {
            if ghosts.contains(&i)
                || !pose_matches(&obj.transform, self.sim_poses.sim_render_poses[i])
            {
                continue;
            }
            let (p, r, s) = self.sim_poses.sim_curr_poses[i];
            obj.transform.position = p;
            obj.transform.rotation = r;
            obj.transform.scale = s;
        }
    }

    /// Interpolation de rendu (cf. `advance_play`) : écrit dans les transforms un
    /// mélange des poses de l'avant-dernier (`alpha` = 0) et du dernier (`alpha` = 1)
    /// pas de simulation. Purement visuel : l'état de simulation vit dans les corps
    /// rigides et `sim_curr_poses`, restauré avant le pas suivant. Sans effet si les
    /// instantanés ne couvrent pas la scène actuelle (début de Play, objet ajouté).
    pub(super) fn blend_render_poses(&mut self, alpha: f32) {
        let n = self.scene.objects.len();
        if self.sim_poses.sim_prev_poses.len() != n || self.sim_poses.sim_curr_poses.len() != n {
            // Instantanés inexploitables (début de Play, objet ajouté) : invalide
            // aussi les poses de rendu, sinon `restore_sim_poses` comparerait les
            // transforms à un mélange d'une scène qui n'existe plus.
            self.sim_poses.sim_render_poses.clear();
            return;
        }
        let alpha = alpha.clamp(0.0, 1.0);
        // Les « fantômes » réseau ont leur propre interpolation, pilotée par les
        // snapshots serveur à la frame (cf. `poll_network`) : le mélange local les
        // ferait revenir en arrière sur une pose de simulation qui ne les pilote pas.
        let ghosts = self.remote_player_scene_indices();
        self.sim_poses.sim_render_poses.clear();
        for (i, obj) in self.scene.objects.iter_mut().enumerate() {
            let (pp, pr, ps) = self.sim_poses.sim_prev_poses[i];
            let (cp, cr, cs) = self.sim_poses.sim_curr_poses[i];
            // Une **téléportation** (ancre FX déplacée sur la cible, respawn…) n'est
            // pas un mouvement : l'interpoler tracerait une traînée entre les deux
            // points. Au-delà d'un déplacement impossible en un seul pas de 1/60 s
            // (`TELEPORT_SNAP_PER_STEP`), on claque directement sur la pose finale.
            let snap = if self.race.is_some() {
                RACE_SNAP_PER_STEP
            } else {
                TELEPORT_SNAP_PER_STEP
            };
            let teleported = (cp - pp).length_squared() > snap * snap;
            if !ghosts.contains(&i) {
                if teleported {
                    obj.transform.position = cp;
                    obj.transform.rotation = cr;
                    obj.transform.scale = cs;
                } else {
                    obj.transform.position = pp.lerp(cp, alpha);
                    obj.transform.rotation = pr.slerp(cr, alpha);
                    obj.transform.scale = ps.lerp(cs, alpha);
                }
            }
            // Mémorise ce que le mélange vient d'écrire (pose des fantômes incluse,
            // pour garder l'indexation alignée) : référence de `restore_sim_poses`
            // pour détecter une écriture externe survenue après cette frame.
            self.sim_poses.sim_render_poses.push((
                obj.transform.position,
                obj.transform.rotation,
                obj.transform.scale,
            ));
        }
    }
}

#[cfg(test)]
#[path = "simulation_tests.rs"]
mod tests;
