//! Golden test du **mode film** (audit 14/12, L2) : un plan d'épisode est rendu de bout en
//! bout (décor → pose caméra avec anti-obstruction → rendu HQ → flou de mouvement → look
//! dessin animé) puis comparé à une image de référence versionnée dans `tests/golden/`.
//!
//! Les goldens de `golden_render.rs` ne couvrent que le rendu de l'éditeur : un changement du
//! renderer HQ (MSAA, ombres), du look (`film::fx`) ou de la caméra de film pouvait dégrader
//! tous les épisodes sans alerte.
//!
//! Le décor est **construit ici** (pas la démo « hameau », qui évolue) : ce golden ne doit
//! dériver que si le rendu du film change. Pas de sous-titres : leur police dépend de la
//! machine (`fx::load_font`), et ils ont leurs propres tests unitaires.
//!
//! Régénérer après un changement **voulu** :
//! ```text
//! UPDATE_GOLDEN=1 cargo test --test golden_film
//! ```
//! puis regarder `tests/golden/film_avoid.png` avant de le commiter.
//!
//! Comme `golden_render` : sans GPU (CI `ubuntu-latest`) les tests sont **sautés**, pas en échec.

use std::path::{Path, PathBuf};

use motor3derust::app::AppState;
use motor3derust::film::Director;
use motor3derust::film::model::Episode;
use motor3derust::gfx::renderer::Renderer;
use motor3derust::scene::{Light, MeshKind, Scene, SceneObject, Sky, Transform};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;
/// Écart maximal toléré par canal (0..255) avant de compter un pixel comme différent.
const CHANNEL_TOLERANCE: i32 = 12;
/// Fraction maximale de pixels divergents (absorbe l'anti-aliasing et le filtrage GPU).
const MAX_DIFFERING_RATIO: f64 = 0.01;

fn object(
    name: &str,
    mesh: MeshKind,
    pos: [f32; 3],
    scale: [f32; 3],
    color: [f32; 3],
) -> SceneObject {
    SceneObject {
        name: name.into(),
        mesh,
        transform: Transform {
            scale: glam::Vec3::from(scale),
            ..Transform::from_pos(glam::Vec3::from(pos))
        },
        color,
        ..Default::default()
    }
}

/// Décor : un sol, un mur large derrière lequel se trouve la caméra demandée par le plan, et
/// un « Héros » (sphère) que la caméra regarde. Sans anti-obstruction on filme l'envers du mur.
fn fixture_scene() -> Scene {
    Scene {
        objects: vec![
            object(
                "Sol",
                MeshKind::Plane,
                [0.0, 0.0, 0.0],
                [12.0, 1.0, 12.0],
                [0.45, 0.65, 0.35],
            ),
            object(
                "Mur",
                MeshKind::Cube,
                [0.0, 1.5, -3.0],
                [4.0, 3.0, 0.4],
                [0.8, 0.55, 0.4],
            ),
            object(
                "Héros",
                MeshKind::Sphere,
                [-1.0, 0.5, 0.0],
                [1.0, 1.0, 1.0],
                [0.9, 0.3, 0.25],
            ),
            object(
                "Arbre",
                MeshKind::Cube,
                [3.5, 1.0, 1.0],
                [0.6, 2.0, 0.6],
                [0.3, 0.5, 0.3],
            ),
        ],
        light: Light {
            dir: [-0.4, 1.0, -0.7],
            color: [1.0, 0.98, 0.92],
            ambient: 0.65,
        },
        sky: Sky {
            bloom_intensity: 0.0,
            sun_glow: 0.0,
            fog_height_base: 0.0,
            fog_height_falloff: 0.0,
            ..Sky::default()
        },
        ..Default::default()
    }
}

fn episode_json(avoid: bool) -> String {
    format!(
        r#"{{
          "width": {WIDTH}, "height": {HEIGHT}, "fps": 30, "supersample": 1,
          "msaa": 1, "shadow_size": 1024, "motion_samples": 3, "shutter": 0.3,
          "shots": [{{
            "name": "Derrière le mur", "duration": 2.0, "scene": "scene.json",
            "look_at": "Héros", "look_offset": [0, 0.3, 0],
            "camera": {{
              "from": {{"yaw": 180, "pitch": 16, "distance": 5.5}},
              "to":   {{"yaw": 168, "pitch": 14, "distance": 5}},
              "avoid": {avoid}
            }},
            "tracks": [{{"obj": "Héros", "start": 0.0, "end": 2.0,
                         "from": {{"pos": [-1.0, 0.5, 0.0]}}, "to": {{"pos": [0.5, 0.5, 0.5]}}}}]
          }}]
        }}"#
    )
}

/// Dossier de travail **unique par appel** (les tests tournent en parallèle : un nom fixe
/// ferait supprimer le décor d'un test par un autre).
fn workdir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("rusteegear-golden-film-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `None` sans GPU exploitable (cf. `golden_render::render_headless`).
fn render_still(avoid: bool) -> Option<Vec<u8>> {
    let dir = workdir();
    fixture_scene()
        .save(&dir.join("scene.json").to_string_lossy())
        .expect("écriture du décor de test");
    let ep = Episode::from_json(&episode_json(avoid)).expect("épisode de test valide");
    let director = Director::new(ep, Path::new(&dir)).expect("réalisateur");
    let ep = director.episode();
    let mut renderer = match pollster::block_on(Renderer::new_headless_hq(
        WIDTH * ep.supersample,
        HEIGHT * ep.supersample,
        ep.msaa,
        ep.shadow_size,
    )) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("golden_film : pas de GPU headless ({e}) — test sauté, pas en échec.");
            return None;
        }
    };
    let mut app = AppState::default();
    let img = director
        .still(&mut app, &mut renderer, 0, 1.0)
        .expect("rendu du plan");
    let _ = std::fs::remove_dir_all(&dir);
    Some(img)
}

fn diff_ratio(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len(), "tailles d'image différentes");
    let pixels = a.len() / 4;
    let differing = (0..pixels)
        .filter(|i| {
            (0..4).any(|c| (a[i * 4 + c] as i32 - b[i * 4 + c] as i32).abs() > CHANNEL_TOLERANCE)
        })
        .count();
    differing as f64 / pixels as f64
}

fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

fn assert_matches_golden(name: &str, actual: &[u8]) {
    let path = golden_path(name);
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        image::save_buffer(&path, actual, WIDTH, HEIGHT, image::ColorType::Rgba8)
            .unwrap_or_else(|e| panic!("écriture golden {path:?} impossible : {e}"));
        eprintln!("golden régénéré : {path:?}");
        return;
    }
    let expected = image::open(&path)
        .unwrap_or_else(|e| {
            panic!(
                "golden absent ou illisible : {path:?} ({e}). \
                 Régénérer avec : UPDATE_GOLDEN=1 cargo test --test golden_film"
            )
        })
        .to_rgba8();
    assert_eq!(
        (expected.width(), expected.height()),
        (WIDTH, HEIGHT),
        "dimensions du golden"
    );
    let ratio = diff_ratio(expected.as_raw(), actual);
    if ratio > MAX_DIFFERING_RATIO {
        let actual_path = golden_path(&format!("{name}.actual.png"));
        let _ = image::save_buffer(&actual_path, actual, WIDTH, HEIGHT, image::ColorType::Rgba8);
        panic!(
            "rendu du film divergent de {path:?} : {:.2}% des pixels dépassent la tolérance \
             (max {:.2}%). Image obtenue : {actual_path:?}. Si le changement est voulu : \
             UPDATE_GOLDEN=1 cargo test --test golden_film",
            ratio * 100.0,
            MAX_DIFFERING_RATIO * 100.0
        );
    }
}

#[test]
fn golden_film_shot_with_camera_avoidance() {
    let Some(img) = render_still(true) else {
        return;
    };
    assert_matches_golden("film_avoid.png", &img);
}

/// Deux rendus du même plan sont **identiques** : le film est déterministe (flou de mouvement,
/// tremblement et anti-obstruction compris). Sans cela le golden clignoterait.
#[test]
fn film_render_is_deterministic() {
    let Some(a) = render_still(true) else { return };
    let b = render_still(true).expect("le GPU était disponible au premier rendu");
    assert_eq!(a, b, "deux rendus du même plan diffèrent");
}

/// L'anti-obstruction a un effet réel : sans elle la caméra filme l'envers du mur. Garde-fou
/// contre un golden régénéré par erreur à partir d'une image où `avoid` ne fait rien.
#[test]
fn camera_avoidance_changes_the_picture() {
    let Some(with) = render_still(true) else {
        return;
    };
    let without = render_still(false).expect("le GPU était disponible au premier rendu");
    let ratio = diff_ratio(&with, &without);
    assert!(
        ratio > 0.2,
        "l'anti-obstruction devrait changer nettement l'image ; seuls {:.2}% des pixels diffèrent",
        ratio * 100.0
    );
}
