//! Rendus headless du crowd runner (`docs/img/crowd_*.png`) : depart, portes,
//! horde, boss. Pilote le meilleur chemin aux fleches simulees (`tilt.x`).
//! Necessite un GPU. Usage :
//! `cargo run --example gen_crowd_preview --profile dev-fast`

use glam::Vec3;
use motor3derust::app::AppState;
use motor3derust::gfx::renderer::Renderer;

const W: u32 = 720;
const H: u32 = 1280;
/// Profondeurs des rangees de portes et cote a prendre (meilleur chemin).
const ROWS: [(f32, f32); 6] = [
    (-20.0, -1.0),
    (-42.0, -1.0),
    (-64.0, 1.0),
    (-86.0, 1.0),
    (-108.0, -1.0),
    (-130.0, 1.0),
];

fn shot(renderer: &mut Renderer, app: &mut AppState, name: &str) {
    let pixels = renderer.render_scene_headless(app, W, H);
    let out = format!("{}/docs/img/crowd_{name}.png", env!("CARGO_MANIFEST_DIR"));
    image::save_buffer(&out, &pixels, W, H, image::ColorType::Rgba8).unwrap();
    println!("ecrit : {out}");
}

fn main() {
    let mut renderer = pollster::block_on(Renderer::new_headless(W, H)).expect("GPU requis");
    let mut app = AppState::default();
    assert!(app.load_demo("crowd"));
    app.camera.aspect = W as f32 / H as f32;
    app.playing = true;
    // Premier passage : applique la camera de jeu (angle, distance).
    app.advance_play();
    let marks = [
        (0.5_f32, "depart"),
        (5.5, "portes"),
        (19.6, "horde"),
        (24.0, "boss"),
    ];
    let mut next = 0;
    for step in 0..60 * 60 {
        let chef = app.scene.objects[0].transform.position;
        let army_z = chef.z + 5.0;
        app.input_state.tilt.0 = ROWS
            .iter()
            .find(|r| r.0 < army_z - 0.5)
            .map_or(0.0, |r| r.1);
        app.advance_steps(1);
        // Camera de suivi (normalement lissee par `advance_play` au rythme reel).
        app.camera.target = app.scene.objects[0].transform.position + Vec3::new(0.0, 1.0, 0.0);
        let t = step as f32 / 60.0;
        if next < marks.len() && t >= marks[next].0 {
            shot(&mut renderer, &mut app, marks[next].1);
            println!("  hud : {:?}", app.hud_texts);
            next += 1;
        }
        if next == marks.len() {
            break;
        }
    }
}
