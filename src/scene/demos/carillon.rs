use super::*;

/// Décalage horizontal (m) des tubes impairs d'un couloir : les tubes alternent
/// entre x = 0 et x = `CARILLON_STEP_X` (colonne en zigzag). La bille arrive sur
/// chaque tube du côté opposé à celui d'où elle vient, ce qui inverse son sens de
/// roulement — sur un escalier monotone, la vitesse horizontale s'accumulait et
/// la bille sautait des tubes (constaté par `each_ball_rings_every_tube…`).
pub(crate) const CARILLON_STEP_X: f32 = 0.3;

/// Abscisse du tube `k` (0 = le plus haut) d'un couloir.
pub(crate) fn carillon_tube_x(k: usize) -> f32 {
    (k % 2) as f32 * CARILLON_STEP_X
}
/// Dénivelé (m) entre deux tubes successifs d'un couloir.
pub(crate) const CARILLON_STEP_Y: f32 = 0.4;
/// Hauteur (m) du premier tube de chaque couloir.
const CARILLON_TOP_Y: f32 = 3.6;
/// Rayon (m) d'un tube et d'une bille.
const TUBE_RADIUS: f32 = 0.08;
const BALL_RADIUS: f32 = 0.07;

/// Hauteur de chute (m) de chaque bille avant le premier tube de son couloir.
/// Toutes identiques : lâchée de plus haut, une bille arrive trop vite et saute
/// des tubes — les départs sont donc décalés par des trappes (cf. plus bas).
const BALL_DROP: f32 = 0.25;

/// Les trois couloirs : (profondeur z, instant de lâcher en s, notes de haut en
/// bas). Une bille par couloir dévale sa colonne de tubes et les fait sonner
/// l'un après l'autre — les deux premiers jouent le début du thème de Zelda
/// (« La — Mi. La La Si Do# Ré | Mi — Mi Fa Sol La »), le troisième la basse
/// de l'intro (La, Sol, Fa, Mi). Une bille lâchée après 0 s attend sur une
/// trappe que son script escamote à l'heure dite (`obj.visible = false`
/// désactive aussi son collider).
pub(crate) const CARILLON_LANES: [(f32, f32, [&str; 8]); 3] = [
    (-0.9, 0.0, ["A4", "E4", "A4", "A4", "B4", "C#5", "D5", "E5"]),
    (0.0, 3.0, ["E5", "E5", "F5", "G5", "A5", "G5", "F5", "E5"]),
    (0.9, 6.0, ["A2", "A3", "G2", "G3", "F2", "F3", "E2", "E3"]),
];

/// Couleur d'un tube selon sa note (classe de hauteur → teinte, comme les
/// tubes arc-en-ciel des machines à billes) : même note, même couleur.
fn note_color(note: &str) -> [f32; 3] {
    let hz = crate::runtime::sfx::note_hz(note).unwrap_or(440.0);
    let pitch_class = (12.0 * (hz / 261.63).log2()).rem_euclid(12.0);
    let h = pitch_class / 12.0 * 6.0;
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    let (r, g, b) = match h as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    // Teintes adoucies (aluminium anodisé), pas des primaires saturées.
    [0.3 + 0.7 * r, 0.3 + 0.7 * g, 0.3 + 0.7 * b]
}

/// Script d'un tube : joue sa note quand une bille **commence** à le toucher,
/// d'autant plus fort que l'impact est rapide (≈ 3 m/s = pleine force), et
/// s'illumine brièvement. Les frôlements (< 0,25 m/s) restent muets.
fn tube_script(note: &str) -> String {
    format!(
        "if obj.hit and obj.hit_speed > 0.25 then\n\
         \x20 tube(\"{note}\", obj.hit_speed / 3)\n\
         \x20 save.set(\"flash_\" .. obj.y .. obj.z, time)\n\
         end\n\
         local t = save.get(\"flash_\" .. obj.y .. obj.z)\n\
         obj.emissive = math.max(0.15, t and 1.5 - (time - t) * 4 or 0)\n"
    )
}

/// Script du bac de réception : compte les billes arrivées et relance la
/// scène 2 s après la dernière (`restart()` remet aussi `save` à zéro) —
/// le carillon rejoue en boucle sans intervention.
fn tray_script(balls: usize) -> String {
    format!(
        "if obj.hit then\n\
         \x20 local n = save.get(\"billes\") or 0\n\
         \x20 for _, name in ipairs(obj.hit_names) do\n\
         \x20   if string.sub(name, 1, 5) == \"Bille\" then n = n + 1 end\n\
         \x20 end\n\
         \x20 save.set(\"billes\", n)\n\
         end\n\
         if (save.get(\"billes\") or 0) >= {balls} then\n\
         \x20 local fin = save.get(\"fin\")\n\
         \x20 if not fin then save.set(\"fin\", time) elseif time - fin > 2 then restart() end\n\
         end\n"
    )
}

impl Scene {
    /// Démo **Carillon à billes** : trois escaliers de tubes accordés, une bille
    /// par escalier qui les fait sonner en roulant de l'un à l'autre — vitrine de
    /// l'instrument Lua `tube(note, force)` et des débuts de contact `obj.hit`
    /// (cf. `runtime::sfx::play_tube`, `Physics::take_hits`). Aucun joueur : on
    /// regarde et on écoute ; la scène se relance seule quand tout est tombé.
    pub fn carillon_demo() -> Self {
        let mut objects = Vec::new();
        let mut sol = demo_obj("Sol", MeshKind::Plane, Vec3::ZERO);
        sol.transform = sol.transform.with_scale(Vec3::new(12.0, 1.0, 8.0));
        sol.physics = PhysicsKind::Static;
        sol.color = [0.86, 0.85, 0.82];
        objects.push(sol);

        let lying = glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let mut balls = 0;
        for (lane, &(z, release, notes)) in CARILLON_LANES.iter().enumerate() {
            for (k, note) in notes.iter().enumerate() {
                let pos = Vec3::new(
                    carillon_tube_x(k),
                    CARILLON_TOP_Y - k as f32 * CARILLON_STEP_Y,
                    z,
                );
                let mut tube = demo_obj(&format!("Tube {note}"), MeshKind::Cylinder, pos);
                tube.transform.rotation = lying;
                // Cylindre couché : son axe local Y devient la profondeur Z.
                tube.transform =
                    tube.transform
                        .with_scale(Vec3::new(TUBE_RADIUS * 2.0, 0.7, TUBE_RADIUS * 2.0));
                tube.physics = PhysicsKind::Static;
                tube.color = note_color(note);
                tube.metallic = 0.35;
                tube.roughness = 0.35;
                tube.emissive = 0.15;
                tube.script = tube_script(note);
                objects.push(tube);
            }
            // Bille lâchée juste à droite du sommet du premier tube : elle roule
            // vers l'aval (+x) plutôt que de tenir en équilibre.
            let ball_y = CARILLON_TOP_Y + TUBE_RADIUS + BALL_RADIUS + BALL_DROP;
            let mut bille = demo_obj(
                &format!("Bille {}", lane + 1),
                MeshKind::Sphere,
                Vec3::new(0.03, ball_y, z),
            );
            if release > 0.0 {
                let mut trappe = demo_obj(
                    &format!("Trappe {}", lane + 1),
                    MeshKind::Cube,
                    Vec3::new(0.03, ball_y - BALL_RADIUS - 0.02, z),
                );
                trappe.transform = trappe.transform.with_scale(Vec3::new(0.2, 0.04, 0.2));
                trappe.physics = PhysicsKind::Static;
                trappe.color = [0.35, 0.35, 0.38];
                trappe.script = format!("if time >= {release} then obj.visible = false end");
                objects.push(trappe);
            }
            bille.transform = bille.transform.with_scale(Vec3::splat(BALL_RADIUS * 2.0));
            bille.physics = PhysicsKind::Dynamic;
            bille.ccd = true;
            bille.color = [0.75, 0.82, 0.95];
            bille.metallic = 0.2;
            bille.roughness = 0.1;
            objects.push(bille);
            balls += 1;
        }

        let mut bac = demo_obj(
            "Bac",
            MeshKind::Cube,
            Vec3::new(CARILLON_STEP_X * 0.5, 0.1, 0.0),
        );
        bac.transform = bac.transform.with_scale(Vec3::new(1.6, 0.2, 3.0));
        bac.physics = PhysicsKind::Static;
        bac.color = [0.55, 0.4, 0.28];
        bac.script = tray_script(balls);
        objects.push(bac);
        // Rebords : sans eux, les billes roulent hors du bac et à travers la scène.
        for (dx, dz, sx, sz) in [
            (-0.8, 0.0, 0.06, 3.0),
            (0.8, 0.0, 0.06, 3.0),
            (0.0, -1.5, 1.6, 0.06),
            (0.0, 1.5, 1.6, 0.06),
        ] {
            let mut rebord = demo_obj(
                "Rebord du bac",
                MeshKind::Cube,
                Vec3::new(CARILLON_STEP_X * 0.5 + dx, 0.3, dz),
            );
            rebord.transform = rebord.transform.with_scale(Vec3::new(sx, 0.25, sz));
            rebord.physics = PhysicsKind::Static;
            rebord.color = [0.45, 0.32, 0.22];
            objects.push(rebord);
        }

        Scene {
            objects,
            camera_follow: false,
            game_camera: Some(GameCamera {
                target: [CARILLON_STEP_X * 0.5, 2.0, 0.0],
                // De trois quarts : les trois couloirs côte à côte, comme un mur
                // de tubes.
                yaw: 1.13,
                pitch: 0.21,
                distance: 7.0,
                ortho_height: 0.0,
                min_width: 0.0,
            }),
            point_lights: vec![PointLight {
                position: [1.0, 5.0, 3.0],
                color: [1.0, 0.96, 0.9],
                intensity: 1.2,
                range: 14.0,
                ..PointLight::default()
            }],
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::physics::Physics;

    /// Chaque bille doit faire sonner **tous** les tubes de son couloir, une
    /// fois chacun, de haut en bas — sinon la mélodie est incomplète ou dans le
    /// désordre. Simule la physique seule (pas de scripts) et lit les débuts de
    /// contact comme le ferait `AppState`.
    #[test]
    fn each_ball_rings_every_tube_of_its_lane_once_in_order() {
        let mut scene = Scene::carillon_demo();
        let mut phys = Physics::build(&scene);
        // Tube `k` du couloir `lane` repéré par sa position (plusieurs tubes d'un
        // même couloir jouent la même note, donc portent le même nom).
        let tube_at = |lane: usize, idx: usize, s: &Scene| {
            let p = s.objects[idx].transform.position;
            (s.objects[idx].name.starts_with("Tube") && (p.z - CARILLON_LANES[lane].0).abs() < 0.01)
                .then(|| ((CARILLON_TOP_Y - p.y) / CARILLON_STEP_Y).round() as usize)
        };
        let ball_idx: Vec<usize> = (0..CARILLON_LANES.len())
            .map(|l| {
                let name = format!("Bille {}", l + 1);
                scene
                    .objects
                    .iter()
                    .position(|o| o.name == name)
                    .expect("bille")
            })
            .collect();
        let mut rings: Vec<Vec<(usize, f32, f32)>> = vec![Vec::new(); CARILLON_LANES.len()];
        // Trappes : ouvertes à l'heure dite, comme le ferait leur script.
        let gates: Vec<(usize, f32)> = CARILLON_LANES
            .iter()
            .enumerate()
            .filter_map(|(l, lane)| {
                let name = format!("Trappe {}", l + 1);
                Some((scene.objects.iter().position(|o| o.name == name)?, lane.1))
            })
            .collect();
        assert_eq!(gates.len(), 2, "une trappe par couloir lâché après 0 s");
        for step in 0..60 * 14 {
            let t = step as f32 / 60.0;
            for &(gate, release) in &gates {
                if (t - release).abs() < 0.5 / 60.0 {
                    phys.set_object_solid(gate, false);
                }
            }
            phys.step(1.0 / 60.0, &mut scene);
            for (a, b, speed) in phys.take_hits() {
                for (lane, &bi) in ball_idx.iter().enumerate() {
                    let other = match (a == bi, b == bi) {
                        (true, _) => b,
                        (_, true) => a,
                        _ => continue,
                    };
                    if let Some(k) = tube_at(lane, other, &scene) {
                        rings[lane].push((k, step as f32 / 60.0, speed));
                    }
                }
            }
        }
        for (lane, r) in rings.iter().enumerate() {
            let order: Vec<usize> = r.iter().filter(|h| h.2 > 0.25).map(|h| h.0).collect();
            assert_eq!(
                order,
                (0..8).collect::<Vec<_>>(),
                "couloir {lane} : tubes sonnés {r:?}"
            );
        }
    }
}
