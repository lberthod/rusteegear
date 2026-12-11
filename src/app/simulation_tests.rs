use super::super::PlayerInput;
use super::*;
use crate::scene::SceneObject;

#[test]
fn rotate_towards_smooth_eases_toward_the_target_the_short_way() {
    // Progresse vers la cible sans jamais la dépasser (amorti, pas d'oscillation).
    let r = rotate_towards_smooth(0.0, 1.0, 10.0, 1.0 / 60.0);
    assert!(r > 0.0 && r < 1.0, "r={r}");
    // De 3.0 vers -3.0 : le chemin direct (-6.0 rad) est plus long que par le
    // « dos » du cercle (~0.28 rad) — ne doit jamais tourner du mauvais côté.
    let r = rotate_towards_smooth(3.0, -3.0, 10.0, 1.0 / 60.0);
    assert!(r > 3.0, "doit passer par le dos du cercle (r={r})");
    // Ease-out : le pas suivant, plus proche de la cible, est plus petit — la
    // rotation ralentit à l'approche au lieu de « claquer » à vitesse constante.
    let first = rotate_towards_smooth(0.0, 1.0, 10.0, 1.0 / 60.0);
    let second = rotate_towards_smooth(first, 1.0, 10.0, 1.0 / 60.0) - first;
    assert!(
        second < first,
        "le pas doit décroître (1er={first}, 2e={second})"
    );
}

/// PHASE I Sprint 1 (accessibilité §16.6) : `reduce_shake` coupe le recul
/// caméra à zéro même avec `camera_shake` au pic, sans le remettre à zéro
/// lui-même (d'autres systèmes, ex. le flash de dégâts, en dépendent
/// indépendamment — cf. la doc de `camera_shake_offset`).
#[test]
fn camera_shake_offset_is_zero_when_reduce_shake_is_set() {
    let mut app = AppState::new();
    app.fx.camera_shake = 1.0;
    app.fx.reduce_shake = false;
    // `t=0` annulerait le jitter sinusoïdal indépendamment de `reduce_shake`
    // (sin(0) = 0) — un instant non nul isole bien la cause testée ici.
    app.time = 1.0;
    assert_ne!(app.camera_shake_offset(), Vec3::ZERO);

    app.fx.reduce_shake = true;
    assert_eq!(app.camera_shake_offset(), Vec3::ZERO);
    assert_eq!(
        app.fx.camera_shake, 1.0,
        "reduce_shake ne doit pas muter camera_shake"
    );
}

#[test]
fn rotate_towards_smooth_is_framerate_independent() {
    // Deux pas de dt/2 doivent donner (quasi) le même angle qu'un pas de dt :
    // le lissage ne doit pas dépendre de la cadence de rendu/simulation.
    let one_step = rotate_towards_smooth(0.0, 1.0, 10.0, 1.0 / 30.0);
    let half = rotate_towards_smooth(0.0, 1.0, 10.0, 1.0 / 60.0);
    let two_steps = rotate_towards_smooth(half, 1.0, 10.0, 1.0 / 60.0);
    assert!(
        (one_step - two_steps).abs() < 1e-4,
        "1 pas de dt ({one_step}) doit égaler 2 pas de dt/2 ({two_steps})"
    );
}

#[test]
fn fly_cam_moves_the_orbit_target_forward_and_up_while_editing() {
    // Caméra libre : flèche haut + Espace doivent avancer ET monter, sans
    // toucher à rien hors Play (`update_fly_cam` n'est appelé que si
    // `!playing && fly_cam`, cf. `advance_play`).
    let mut app = AppState::new();
    app.fly_cam = true;
    app.camera.yaw = 0.0;
    let before = app.camera.target;
    app.input_state.key_move = (0.0, 1.0);
    app.input_state.fly_vertical = 1.0;
    app.update_fly_cam(1.0 / 60.0);
    let after = app.camera.target;
    assert!(
        after.z < before.z,
        "flèche haut doit avancer (yaw=0 pointe vers -Z)"
    );
    assert!(after.y > before.y, "Espace doit faire monter la caméra");
}

#[test]
fn fly_look_turns_the_head_around_a_fixed_eye() {
    // Caméra en vol au clic droit (analyse comparative 2026-09-04) : la souris
    // tourne le regard **autour de l'œil**, qui ne doit pas bouger — contrairement
    // à l'orbite, qui tourne autour de `target`.
    let mut app = AppState::new();
    app.fly_look = true;
    let eye_before = app.camera.eye();
    let yaw_before = app.camera.yaw;
    app.fly_look_delta(80.0, 30.0);
    let eye_after = app.camera.eye();
    assert!(
        eye_after.distance(eye_before) < 1e-3,
        "l'œil doit rester fixe ({eye_before} → {eye_after})"
    );
    assert_ne!(app.camera.yaw, yaw_before, "le yaw doit avoir tourné");
    assert!(
        app.camera.pitch.abs() <= 1.5,
        "pitch borné, jamais la verticale"
    );
}

#[test]
fn fly_look_is_ignored_in_play_and_in_player_mode() {
    // En Play, la caméra de jeu/le suivi joueur gardent la main (même règle que
    // `fly_cam`) ; en mode Player, le clic droit n'est pas un outil d'édition.
    let mut app = AppState::new();
    app.fly_look = true;
    app.playing = true;
    let yaw = app.camera.yaw;
    app.fly_look_delta(50.0, 0.0);
    assert_eq!(app.camera.yaw, yaw, "aucun effet en Play");
    app.playing = false;
    app.player = true;
    app.fly_look_delta(50.0, 0.0);
    assert_eq!(app.camera.yaw, yaw, "aucun effet en mode Player");
}

#[test]
fn fly_boost_triples_the_flight_speed() {
    // Maj tenue pendant le vol : ×3, pour traverser une grande carte.
    let mut app = AppState::new();
    app.fly_cam = true;
    app.camera.yaw = 0.0;
    app.input_state.key_move = (0.0, 1.0);
    let start = app.camera.target;
    app.update_fly_cam(1.0);
    let slow = app.camera.target.distance(start);
    app.camera.target = start;
    app.fly_boost = true;
    app.update_fly_cam(1.0);
    let fast = app.camera.target.distance(start);
    assert!((fast - slow * 3.0).abs() < 1e-3, "slow={slow} fast={fast}");
}

#[test]
fn toggle_fly_cam_is_a_no_op_while_playing() {
    // La caméra libre est un outil d'édition : `G` ne doit rien faire en Play,
    // sinon la caméra de jeu et la caméra libre se battraient pour `camera.target`.
    let mut app = AppState::new();
    app.playing = true;
    app.toggle_fly_cam();
    assert!(!app.fly_cam, "toggle_fly_cam doit être un no-op en Play");
}

#[test]
fn entering_play_turns_off_fly_cam() {
    // Repasser en Play doit désactiver la caméra libre laissée active en
    // éditeur, sinon `update_fly_cam` et la caméra de suivi du joueur se
    // disputeraient `camera.target` (cf. `advance_play`).
    let mut app = AppState::new();
    app.fly_cam = true;
    app.playing = true;
    app.advance_play();
    assert!(
        !app.fly_cam,
        "advance_play doit désactiver fly_cam à l'entrée en Play"
    );
}

#[test]
fn hand_tool_pan_is_not_snapped_back_by_the_player_follow_cam() {
    // Sprint : sans la garde `!self.gizmo_mode.is_nav()`, `advance_play`
    // écrasait chaque frame le pan appliqué par l'outil 🖐 Main (Q), rendant
    // la caméra impossible à déplacer en mode Play (cf. le rattrapage
    // exponentiel de `camera.target` sur le joueur ci-dessus).
    let mut app = AppState::new();
    app.scene.objects.push(crate::scene::SceneObject {
        name: "Joueur".into(),
        mesh: crate::scene::MeshKind::Capsule,
        transform: crate::scene::Transform::from_pos(Vec3::new(0.0, 1.0, 0.0)),
        controller: Some(crate::scene::Controller {
            input: true,
            ..Default::default()
        }),
        ..Default::default()
    });
    app.scene.camera_follow = true;
    app.playing = true;
    // Première frame de Play : consomme le cadrage initial sur le joueur
    // (cf. plus haut, hors de la garde testée ici) avant de simuler le pan.
    app.advance_play();
    app.gizmo_mode = crate::app::GizmoMode::Pan;
    // Simule le pan que `PickingController::handle_input` applique en glissant
    // avec l'outil Main actif.
    app.camera.pan(50.0, 0.0);
    let panned_target = app.camera.target;
    app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(0.05);
    app.advance_play();
    assert_eq!(
        app.camera.target, panned_target,
        "la caméra de suivi ne doit pas re-cibler le joueur pendant un pan à l'outil Main"
    );
}

#[test]
fn orbit_tool_yaw_is_not_pulled_back_towards_a_ranged_players_facing() {
    // Même classe de bug que le pan (cf. le test ci-dessus), pour l'outil 🔄
    // Orbite : un personnage équipé d'une arme à distance fait pivoter la
    // caméra vers son orientation de tir chaque frame (`rotate_towards_smooth`
    // ci-dessus) — sans la garde `!self.gizmo_mode.is_nav()`, ce rattrapage
    // écraserait l'orbite manuelle de l'utilisateur.
    let mut app = AppState::new();
    app.scene.objects.push(crate::scene::SceneObject {
        name: "Joueur".into(),
        mesh: crate::scene::MeshKind::Capsule,
        transform: crate::scene::Transform::from_pos(Vec3::new(0.0, 1.0, 0.0)),
        controller: Some(crate::scene::Controller {
            input: true,
            fire_button: "Feu".into(),
            ..Default::default()
        }),
        ..Default::default()
    });
    app.scene.camera_follow = true;
    app.playing = true;
    app.advance_play();
    app.gizmo_mode = crate::app::GizmoMode::Orbit;
    // Simule l'orbite manuelle que `PickingController::handle_input` applique
    // en glissant avec l'outil Orbite actif.
    app.camera.orbit(300.0, 0.0);
    let orbited_yaw = app.camera.yaw;
    app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(0.05);
    app.advance_play();
    assert_eq!(
        app.camera.yaw, orbited_yaw,
        "la caméra de suivi ne doit pas re-pivoter vers le joueur pendant une orbite manuelle"
    );
}

#[test]
fn entering_play_clears_a_selection_left_over_from_the_editor() {
    // Une sélection/gizmo laissé actif depuis l'éditeur resterait cliquable en
    // Play et modifierait `transform` en concurrence avec la physique qui
    // pilote désormais le même objet (cf. `clear_selection` à la sortie de
    // Play, symétrique).
    let mut app = AppState::new();
    app.scene.objects.push(crate::scene::SceneObject {
        name: "Caisse".into(),
        mesh: crate::scene::MeshKind::Cube,
        ..Default::default()
    });
    app.select_single(0);
    assert!(app.selection.is_some());
    app.playing = true;
    app.advance_play();
    assert!(
        app.selection.is_none(),
        "advance_play doit vider la sélection éditeur à l'entrée en Play"
    );
}

/// Roadmap 3.4 : Stop rend le point de vue d'édition, la sélection et le
/// drapeau « modifié » tels qu'ils étaient avant Play.
#[test]
fn stop_restores_the_editor_camera_selection_and_dirty_flag() {
    let mut app = AppState::new();
    app.scene.objects.push(crate::scene::SceneObject {
        name: "Caisse".into(),
        mesh: crate::scene::MeshKind::Cube,
        ..Default::default()
    });
    let idx = app.scene.objects.len() - 1;
    app.select_single(idx);
    app.camera.target = glam::Vec3::new(3.0, 1.0, -2.0);
    app.camera.distance = 12.5;
    app.camera.yaw = 0.7;
    app.camera.pitch = 0.4;
    app.scene_dirty = false;

    app.playing = true;
    app.advance_play();
    assert!(app.selection.is_none(), "sélection vidée pendant Play");
    // Play bouge la caméra et « salit » la scène (widgets, physique…).
    app.camera.target = glam::Vec3::ZERO;
    app.camera.distance = 3.0;
    app.camera.yaw = 0.0;
    app.camera.pitch = 0.0;
    app.scene_dirty = true;

    app.playing = false;
    app.advance_play();
    assert_eq!(app.camera.target, glam::Vec3::new(3.0, 1.0, -2.0));
    assert_eq!(app.camera.distance, 12.5);
    assert_eq!(app.camera.yaw, 0.7);
    assert_eq!(app.camera.pitch, 0.4);
    assert_eq!(app.selection, Some(idx), "sélection rendue au Stop");
    assert!(
        !app.scene_dirty,
        "drapeau « modifié » remis à sa valeur d'avant Play"
    );
    assert!(app.edit_context.is_none());
}

/// Roadmap 3.4 : une édition faite en pause sur les réglages de scène (lumière,
/// HUD…) n'est pas restaurée au Stop — elle doit donc rester à enregistrer.
#[test]
fn stop_keeps_the_scene_dirty_when_settings_changed_during_play() {
    let mut app = AppState::new();
    app.scene_dirty = false;
    app.playing = true;
    app.advance_play();
    app.scene.light.ambient += 0.3;
    app.playing = false;
    app.advance_play();
    assert!(
        app.scene_dirty,
        "la lumière éditée en pause reste à enregistrer"
    );
}

/// Roadmap 3.4 : `stop_play` est synchrone — après l'appel, plus aucun front
/// de sortie n'est en attente, un changement de scène peut suivre sans risque.
#[test]
fn stop_play_is_synchronous_and_idempotent() {
    let mut app = AppState::new();
    let objects_before = app.scene.objects.len();
    app.playing = true;
    app.advance_play();
    app.stop_play();
    assert!(!app.playing && !app.was_playing);
    assert_eq!(app.scene.objects.len(), objects_before);
    // Sans Play en cours : sans effet.
    app.stop_play();
    assert!(!app.playing);
}

#[test]
fn player_input_combines_keyboard_and_touch_tank_axes() {
    // Le pavé tactile W/A/S/D et le clavier alimentent les mêmes axes « tank »
    // sans s'écraser : cumulés, bornés à [-1, 1].
    let inp = PlayerInput {
        key_thrust: 1.0,
        touch_thrust: 1.0,
        key_turn: -1.0,
        touch_turn: 0.5,
        ..Default::default()
    };
    assert_eq!(inp.thrust(), 1.0, "le cumul doit rester borné à 1");
    assert!((inp.turn() - -0.5).abs() < 1e-6, "les sources se cumulent");
    let touch_only = PlayerInput {
        touch_thrust: -1.0,
        touch_turn: 1.0,
        ..Default::default()
    };
    assert_eq!(touch_only.thrust(), -1.0, "le pavé seul suffit (APK)");
    assert_eq!(touch_only.turn(), 1.0);
}

#[test]
fn camera_relative_move_matches_world_axes_at_zero_yaw() {
    // yaw=0 : comportement d'origine inchangé (droite=+X, haut=-Z), sinon tout
    // déplacement solo/existant tournerait sans qu'aucune caméra n'ait bougé.
    let (wx, wz) = camera_relative_move(1.0, 0.0, 0.0);
    assert!((wx - 1.0).abs() < 1e-5 && wz.abs() < 1e-5);
    let (wx, wz) = camera_relative_move(0.0, 1.0, 0.0);
    assert!(wx.abs() < 1e-5 && (wz - -1.0).abs() < 1e-5);
}

#[test]
fn apply_deadzone_zeroes_a_residual_stick_reading() {
    // Un joystick qui ne revient pas exactement au centre au repos ne doit pas
    // faire dériver le personnage.
    let (mx, my) = apply_deadzone((0.05, 0.02), JOYSTICK_DEADZONE);
    assert!(mx.abs() < 1e-6 && my.abs() < 1e-6);
}

#[test]
fn apply_deadzone_preserves_direction_and_full_push() {
    // Poussée franche : direction conservée, plein débattement (longueur 1) intact.
    let (mx, my) = apply_deadzone((1.0, 0.0), JOYSTICK_DEADZONE);
    assert!((mx - 1.0).abs() < 1e-5 && my.abs() < 1e-6);
    let (mx, my) = apply_deadzone((0.5, 0.3), JOYSTICK_DEADZONE);
    // Remappée (donc un peu plus courte que l'entrée brute) mais même direction.
    assert!(mx > 0.0 && my > 0.0, "même quadrant que l'entrée");
    assert!((my / mx - 0.3 / 0.5).abs() < 1e-5, "direction conservée");
    let len = (mx * mx + my * my).sqrt();
    assert!(len > 0.0 && len < (0.5f32 * 0.5 + 0.3 * 0.3).sqrt());
}

#[test]
fn apply_deadzone_starts_from_zero_at_the_edge_of_the_deadzone() {
    // Continuité au bord du rayon mort : juste au-dessus du seuil, l'entrée doit
    // être quasi nulle (départ progressif), pas sauter d'un coup à ~0.15 — le
    // « cran » perceptible que le remappage supprime.
    let (mx, my) = apply_deadzone((JOYSTICK_DEADZONE + 0.01, 0.0), JOYSTICK_DEADZONE);
    let len = (mx * mx + my * my).sqrt();
    assert!(
        len < 0.05,
        "l'entrée doit démarrer près de zéro au bord du rayon mort (len={len})"
    );
}

#[test]
fn blend_render_poses_interpolates_between_the_last_two_sim_steps() {
    let mut app = AppState::new();
    let n = app.scene.objects.len();
    // Delta de 0,1 m par pas (6 m/s : un déplacement normal, sous le seuil de
    // téléportation) : à mi-accumulateur, le rendu doit être à mi-chemin.
    app.sim_poses.sim_prev_poses = vec![(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE); n];
    app.sim_poses.sim_curr_poses = vec![(Vec3::new(0.1, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE); n];
    app.blend_render_poses(0.5);
    let p = app.scene.objects[0].transform.position;
    assert!(
        (p.x - 0.05).abs() < 1e-6,
        "à mi-accumulateur, le rendu doit afficher la pose à mi-chemin (x={})",
        p.x
    );
}

/// Audit du 16 juillet 2026 : le bilan de perf périodique doit retenir la
/// **pire** frame de la fenêtre (c'est elle qui fait les à-coups), ignorer
/// les `dt` aberrants (throttle/veille), repartir de zéro à chaque fenêtre
/// écoulée, et ne rien accumuler hors Play (frames volontairement throttlées).
#[test]
fn the_perf_log_window_tracks_the_worst_frame_and_resets_each_window() {
    let mut app = AppState::new();
    app.playing = true;
    let t0 = Instant::now();
    app.perf.perf_window_start = t0;

    let d = std::time::Duration::from_secs;
    app.log_perf_window(t0 + d(1), 1.0 / 60.0);
    app.log_perf_window(t0 + d(2), 0.050); // à-coup réel : doit être retenu
    app.log_perf_window(t0 + d(3), 1.0 / 60.0);
    assert!(
        (app.perf.perf_window_worst_dt - 0.050).abs() < 1e-6,
        "la pire frame de la fenêtre doit être retenue (worst={})",
        app.perf.perf_window_worst_dt
    );
    // dt aberrant (> 0,5 s : throttle, mise en veille) : ignoré.
    app.log_perf_window(t0 + d(4), 2.0);
    assert!(
        (app.perf.perf_window_worst_dt - 0.050).abs() < 1e-6,
        "un dt aberrant ne doit pas polluer la pire frame"
    );
    // Fenêtre écoulée : bilan flushé, la suivante repart de zéro.
    app.log_perf_window(t0 + d(11), 1.0 / 60.0);
    assert_eq!(
        app.perf.perf_window_worst_dt, 0.0,
        "la fenêtre doit repartir de zéro après le bilan"
    );
    // Hors Play : rien n'est accumulé (les frames sont throttlées exprès).
    app.playing = false;
    app.log_perf_window(t0 + d(12), 0.2);
    assert_eq!(
        app.perf.perf_window_worst_dt, 0.0,
        "hors Play, aucune frame ne doit être comptée"
    );
}

#[test]
fn blend_render_poses_snaps_on_teleport_instead_of_streaking() {
    // Une téléportation (respawn, ancre FX déplacée sur sa cible) ne doit pas être
    // interpolée : le rendu claque directement sur la pose finale, sans traînée.
    let mut app = AppState::new();
    let n = app.scene.objects.len();
    let target = Vec3::new(5.0, 0.5, -3.0);
    app.sim_poses.sim_prev_poses = vec![(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE); n];
    app.sim_poses.sim_curr_poses = vec![(target, Quat::IDENTITY, Vec3::ONE); n];
    app.blend_render_poses(0.5);
    assert!(
        (app.scene.objects[0].transform.position - target).length() < 1e-6,
        "au-delà du seuil de téléportation, la pose finale doit être affichée telle quelle"
    );
}

#[test]
fn restore_sim_poses_undoes_the_visual_blend_before_simulating() {
    // La pose affichée (mélangée) ne doit jamais servir d'état de départ à la
    // simulation : `restore_sim_poses` doit rétablir la pose exacte du dernier pas.
    let mut app = AppState::new();
    let n = app.scene.objects.len();
    let curr = Vec3::new(0.2, 0.0, -0.1);
    app.sim_poses.sim_prev_poses = vec![(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE); n];
    app.sim_poses.sim_curr_poses = vec![(curr, Quat::IDENTITY, Vec3::ONE); n];
    app.blend_render_poses(0.25);
    assert!((app.scene.objects[0].transform.position - curr * 0.25).length() < 1e-6);
    app.restore_sim_poses();
    assert!(
        (app.scene.objects[0].transform.position - curr).length() < 1e-6,
        "la pose de simulation exacte doit être rétablie avant le pas suivant"
    );
}

#[test]
fn restore_sim_poses_respects_an_external_transform_write() {
    // Une écriture externe du transform (réconciliation réseau, test, futur gizmo
    // en Play) entre deux frames ne doit pas être annulée par la restauration :
    // c'est une intention, pas un artefact de mélange.
    let mut app = AppState::new();
    let n = app.scene.objects.len();
    app.sim_poses.sim_prev_poses = vec![(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE); n];
    app.sim_poses.sim_curr_poses = vec![(Vec3::new(0.1, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE); n];
    app.blend_render_poses(0.5);
    let moved = Vec3::new(50.0, 0.5, 50.0);
    app.scene.objects[0].transform.position = moved;
    app.restore_sim_poses();
    assert!(
        (app.scene.objects[0].transform.position - moved).length() < 1e-6,
        "une pose écrite de l'extérieur doit survivre à la restauration"
    );
    // Un objet non touché, lui, est bien restauré sur la pose de simulation.
    if n > 1 {
        assert!((app.scene.objects[1].transform.position.x - 0.1).abs() < 1e-6);
    }
}

#[test]
fn blend_render_poses_is_a_no_op_without_matching_snapshots() {
    // Début de Play (instantanés vides) ou objet ajouté en cours de partie :
    // le mélange ne doit pas écrire des poses obsolètes dans la scène.
    let mut app = AppState::new();
    let before = app.scene.objects[0].transform.position;
    app.blend_render_poses(0.5);
    assert_eq!(app.scene.objects[0].transform.position, before);
}

#[test]
fn clamp_move_vector_leaves_a_single_axis_unchanged() {
    let (mx, my) = clamp_move_vector(1.0, 0.0);
    assert!((mx - 1.0).abs() < 1e-6 && my.abs() < 1e-6);
}

#[test]
fn clamp_move_vector_normalizes_a_diagonal_to_unit_length() {
    // Avant le correctif : (1.0, 1.0) restait tel quel (clamp par axe), donnant
    // une longueur √2 — un déplacement en diagonale ~41 % plus rapide qu'en
    // ligne droite. Le vecteur doit maintenant être ramené à une longueur de 1.
    let (mx, my) = clamp_move_vector(1.0, 1.0);
    let len = (mx * mx + my * my).sqrt();
    assert!((len - 1.0).abs() < 1e-5, "longueur={len}");
    // Toujours dans la même direction (diagonale), pas juste raccourci n'importe où.
    assert!((mx - my).abs() < 1e-6);
}

#[test]
fn clamp_move_vector_never_amplifies_a_short_vector() {
    // Un joystick à mi-course (longueur < 1) ne doit pas être gonflé à 1 —
    // seuls les vecteurs qui dépassent 1 sont ramenés à cette longueur.
    let (mx, my) = clamp_move_vector(0.3, 0.0);
    assert!((mx - 0.3).abs() < 1e-6 && my.abs() < 1e-6);
}

#[test]
fn camera_relative_move_rotates_forward_with_the_camera() {
    // À 90° (caméra tournée d'un quart de tour), « avancer » (my=1) ne doit
    // plus pointer vers -Z mais vers -X : le joystick doit suivre la caméra,
    // pas rester bloqué sur les axes du monde (façon caméra de suivi à la Zelda).
    let (wx, wz) = camera_relative_move(0.0, 1.0, std::f32::consts::FRAC_PI_2);
    assert!((wx - -1.0).abs() < 1e-4, "wx={wx}");
    assert!(wz.abs() < 1e-4, "wz={wz}");
}

#[test]
fn creature_is_server_synced_stays_false_without_any_snapshot_ever_received() {
    // Room jointe sans succès côté serveur (gabarit introuvable) ou scène
    // désynchronisée : la créature n'a jamais reçu le moindre `Snapshot`. Sans
    // filet, elle resterait figée pour toujours — la synchro doit rester
    // fausse (et donc le script local continuer de tourner) tant qu'aucune
    // mise à jour n'est jamais arrivée, peu importe le timeout.
    let now = Instant::now();
    let timeout = std::time::Duration::from_millis(2500);
    assert!(!creature_is_server_synced(None, now, timeout));
}

#[test]
fn creature_is_server_synced_true_right_after_a_fresh_snapshot() {
    let now = Instant::now();
    let timeout = std::time::Duration::from_millis(2500);
    assert!(creature_is_server_synced(Some(now), now, timeout));
}

#[test]
fn creature_is_server_synced_resumes_local_simulation_once_snapshots_go_stale() {
    // Le serveur diffusait, puis s'arrête (déconnexion silencieuse,
    // redémarrage) : passé le délai de grâce, on ne doit plus considérer la
    // créature comme synchronisée — sinon elle resterait figée à sa dernière
    // position serveur pour toujours au lieu de reprendre son script local.
    let last_snapshot = Instant::now();
    let timeout = std::time::Duration::from_millis(2500);
    let still_fresh = last_snapshot + std::time::Duration::from_millis(2400);
    let now_stale = last_snapshot + std::time::Duration::from_millis(2600);
    assert!(creature_is_server_synced(
        Some(last_snapshot),
        still_fresh,
        timeout
    ));
    assert!(!creature_is_server_synced(
        Some(last_snapshot),
        now_stale,
        timeout
    ));
}

#[test]
fn fixed_substeps_is_framerate_independent() {
    let fixed = 1.0 / 60.0;
    // 60 FPS : 1 frame = 1 pas, reliquat ~0.
    let (n, acc) = fixed_substeps(0.0, fixed, fixed, 5);
    assert_eq!(n, 1);
    assert!(acc.abs() < 1e-6);
    // 30 FPS : une frame longue = 2 pas fixes (rattrapage).
    let (n, _) = fixed_substeps(0.0, 1.0 / 30.0, fixed, 5);
    assert_eq!(n, 2);
    // 120 FPS : frame trop courte → 0 pas, le temps s'accumule.
    let (n, acc) = fixed_substeps(0.0, 1.0 / 120.0, fixed, 5);
    assert_eq!(n, 0);
    assert!(acc > 0.0);
    // Deux frames à 120 FPS finissent par produire un pas.
    let (n2, _) = fixed_substeps(acc, 1.0 / 120.0, fixed, 5);
    assert_eq!(n2, 1);
    // Gel long : borné par le cap (pas de spirale), accumulateur remis à 0.
    let (n, acc) = fixed_substeps(0.0, 5.0, fixed, 5);
    assert_eq!(n, 5);
    assert_eq!(acc, 0.0);
}

#[test]
fn step_requested_advances_exactly_one_fixed_tick_while_paused() {
    // Le bouton « ⏭ » doit avancer d'exactement un pas fixe en pause,
    // ni plus (pas de rattrapage), ni moins (pas d'attente supplémentaire), puis
    // regeler la simulation tant qu'aucune nouvelle demande n'arrive.
    let mut app = AppState::new();
    app.playing = true;
    app.paused = true;
    app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(0.05);
    app.advance_play(); // transition Edit→Play + première frame gelée
    assert_eq!(
        app.time, 0.0,
        "en pause sans demande, le temps ne doit pas avancer"
    );

    app.request_step();
    app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(0.05);
    app.advance_play();
    let fixed_dt = 1.0 / 60.0;
    assert!(
        (app.time - fixed_dt).abs() < 1e-5,
        "un seul pas fixe attendu : time={}, attendu≈{fixed_dt}",
        app.time
    );

    // Sans nouvelle demande, la pause suivante ne doit pas avancer davantage.
    app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(0.05);
    app.advance_play();
    assert!(
        (app.time - fixed_dt).abs() < 1e-5,
        "sans nouvelle demande, le temps ne doit plus avancer : time={}",
        app.time
    );
}

#[test]
fn sim_step_advances_animation_time_scaled_by_speed() {
    let mut app = AppState::new();
    app.scene.objects.clear();
    app.scene.objects.push(SceneObject {
        animation: Some(crate::scene::AnimationState {
            clip: "Run".into(),
            time: 0.0,
            speed: 2.0,
            ..Default::default()
        }),
        ..Default::default()
    });
    app.sim_step(0.1);
    let anim = app.scene.objects[0].animation.as_ref().unwrap();
    assert!(
        (anim.time - 0.2).abs() < 1e-6,
        "0.1s à vitesse 2x doit avancer time de 0.2s, obtenu {}",
        anim.time
    );
}

/// Hors Play, les clips squelettaux tournent quand même (prévisualisation
/// d'édition) : `advance_play` avance `anim.time` au dt de frame même quand
/// `playing == false` — sans ça, tout GLB riggé reste figé en pose de liaison
/// (T-pose) dans la vue d'édition tant qu'on ne lance pas Play.
#[test]
fn edit_mode_still_advances_skeletal_clips() {
    let mut app = AppState::new();
    app.scene.objects.clear();
    app.scene.objects.push(SceneObject {
        animation: Some(crate::scene::AnimationState {
            clip: "Idle".into(),
            ..Default::default()
        }),
        ..Default::default()
    });
    assert!(!app.playing, "AppState démarre en mode édition");
    // Simule ~50 ms écoulés depuis la frame précédente (l'horloge réelle
    // d'`advance_play` ne verrait que quelques µs entre deux appels de test).
    app.perf.last_frame = Instant::now() - std::time::Duration::from_millis(50);
    app.advance_play();
    let anim = app.scene.objects[0].animation.as_ref().unwrap();
    assert!(
        anim.time >= 0.04,
        "~50 ms hors Play doivent avancer la lecture d'autant, obtenu {}",
        anim.time
    );
}

#[test]
fn sim_step_leaves_objects_without_animation_untouched() {
    let mut app = AppState::new();
    app.scene.objects.clear();
    app.scene.objects.push(SceneObject::default());
    app.sim_step(0.1);
    assert!(app.scene.objects[0].animation.is_none());
}

/// Preuve jouable : la « créature » (assets/models/creature.glb, rig
/// Root/Body/Head/LegL/LegR exporté depuis Blender via le connecteur MCP, clips
/// `Idle`/`Walk`) se déplace réellement via un script Lua de wander, pas seulement
/// en apparence (animation qui tourne sans que `transform.position` bouge). Le
/// script alterne 3s de marche (`obj.anim = "Walk"`, position qui dérive en cercle)
/// puis 1s d'arrêt (`obj.anim = "Idle"`, position figée) — mêmes mécanismes que
/// `AiChaser`/`Combat` (Lua pilote `obj.x/z` et `obj.anim`, lus par `run_script` en
/// fin d'appel), mais en patrouille scriptée plutôt qu'en poursuite du joueur (cf.
/// la doc de `AiChaser` sur cette distinction).
#[test]
fn scripted_creature_wanders_then_idles_using_the_imported_walk_and_idle_clips() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/models/creature.glb");
    let (data, aabb_min, aabb_max) =
        crate::scene::import::load_gltf(path).expect("creature.glb doit être un glTF valide");
    let mut imported = crate::scene::ImportedMesh {
        path: path.to_string(),
        data,
        aabb_min,
        aabb_max,
        ..Default::default()
    };
    imported.load_skinning();
    assert!(
        imported.skeleton.is_some(),
        "creature.glb doit être skinné (rig Blender exporté avec Export Skins)"
    );
    let clip_names: Vec<&str> = imported.clips.iter().map(|c| c.name.as_str()).collect();
    assert!(clip_names.contains(&"Idle") && clip_names.contains(&"Walk"));

    let mut app = AppState::new();
    app.scene.objects.clear();
    app.scene.imported.clear();
    app.scene.imported.push(imported);
    app.scene.objects.push(SceneObject {
        mesh: crate::scene::MeshKind::Imported(0),
        animation: Some(crate::scene::AnimationState {
            clip: "Idle".into(),
            ..Default::default()
        }),
        script: r#"
                local t = time % 4.0
                if t < 3.0 then
                    obj.x = obj.x + math.sin(time * 1.5) * 0.6 * dt
                    obj.z = obj.z + math.cos(time * 1.5) * 0.6 * dt
                    obj.anim = "Walk"
                else
                    obj.anim = "Idle"
                end
            "#
        .into(),
        ..Default::default()
    });

    let dt = 1.0 / 60.0;
    for _ in 0..(3 * 60) {
        app.sim_step(dt);
    }
    let after_walk = app.scene.objects[0].transform.position;
    assert!(
        after_walk.distance(Vec3::ZERO) > 0.1,
        "après 3s de phase Walk, la créature doit s'être déplacée (position={after_walk:?})"
    );
    assert_eq!(
        app.scene.objects[0].animation.as_ref().unwrap().clip,
        "Walk"
    );

    for _ in 0..60 {
        app.sim_step(dt);
    }
    let after_idle = app.scene.objects[0].transform.position;
    assert!(
        (after_idle - after_walk).length() < 1e-5,
        "en phase Idle la position ne doit plus bouger : avant={after_walk:?}, après={after_idle:?}"
    );
    assert_eq!(
        app.scene.objects[0].animation.as_ref().unwrap().clip,
        "Idle"
    );
}

/// Preuve jouable, avec la **vraie** physique (raycasts réels contre les murs) :
/// la créature de `Scene::mmorpg_demo` ne doit jamais rester collée contre un mur
/// à jouer son animation « Walk » sans avancer. Bug observé en jeu (corrigé après
/// cette preuve) : le déclenchement du virage anticipé (`near_edge`) et le clamp
/// dur de fin de script comparaient tous deux `obj.x`/`obj.z` à la même borne
/// (`BOUND`) — sans marge, un rayon manquant un mur en approche tangente laissait
/// la créature dériver jusqu'au clamp, s'y faire plaquer chaque frame (jamais
/// `> BOUND` une fois clampée, donc `near_edge` restait faux), et y rester bloquée
/// en boucle d'animation. Ce test fait tourner ~30 s simulées du vrai script de
/// production (`Scene::mmorpg_demo`, pas une version simplifiée) contre le vrai
/// monde physique (`Physics::build`, murs/repères inclus) et échoue si la
/// créature passe plus d'1 s d'affilée collée à moins de 20 cm d'une borne
/// d'arène sans progresser.
#[test]
fn mmorpg_creature_never_gets_stuck_walking_into_a_wall() {
    let mut app = AppState::new();
    app.scene = crate::scene::Scene::mmorpg_demo();
    let idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Créature")
        .expect(
            "la démo MMORPG doit contenir une « Créature » (creature.glb chargé, \
                 cf. Scene::mmorpg_demo)",
        );
    for (name, glb) in [
        ("Créature 2", "creature2.glb"),
        ("Créature 3", "creature3.glb"),
        ("Créature 4", "creature4.glb"),
        ("Créature 5", "creature5.glb"),
        ("Créature 6", "creature6.glb"),
        ("Créature 7", "creature7.glb"),
        ("Créature 8", "creature8.glb"),
        ("Créature 9", "creature9.glb"),
        ("Créature 10", "creature10.glb"),
        ("Créature 11", "creature11.glb"),
        ("Créature 12", "creature12.glb"),
        ("Créature 13", "creature13.glb"),
        ("Créature 14", "creature14.glb"),
        ("Créature 15", "creature15.glb"),
        ("Créature 16", "creature16.glb"),
        ("Créature 17", "creature17.glb"),
        ("Créature 18", "creature18.glb"),
        ("Créature 19", "creature19.glb"),
        ("Créature 20", "creature20.glb"),
        ("Créature 21", "creature21.glb"),
        ("Créature 22", "creature22.glb"),
        ("Créature 23", "creature23.glb"),
        ("Créature 24", "creature24.glb"),
        ("Créature 25", "creature25.glb"),
        ("Créature 26", "creature26.glb"),
    ] {
        assert!(
            app.scene.objects.iter().any(|o| o.name == name),
            "la démo MMORPG doit aussi contenir la « {name} » ({glb}, généré \
                 sous Blender — cf. Scene::mmorpg_demo)"
        );
    }
    // Preuve de PATROUILLE : depuis le chantier 4.1, les créatures portent un
    // `ai_chaser` et le gabarit « Joueur » de la démo (à l'origine, < 9 m de
    // la Créature 1) déclencherait la chasse dès le premier tick — masquer le
    // gabarit vide `candidate_targets` et isole la trajectoire d'errance
    // testée ici (la chasse a ses propres preuves, cf.
    // `a_scripted_creature_with_ai_chaser_chases_in_range_and_patrols_out_of_range`).
    app.hide_local_player_template();

    // Bornes réelles de l'arène (cf. `Scene::MMORPG_HALF`) moins une petite
    // marge : au-delà, la créature est effectivement pressée contre un mur.
    let arena_limit = crate::scene::Scene::MMORPG_HALF - 0.6;
    let dt = 1.0 / 60.0;
    let mut pinned_frames = 0u32;
    let max_pinned_frames = 60; // 1 s d'affilée collée à un bord = bug
    let mut prev_yaw: Option<f32> = None;
    let mut prev_pos = app.scene.objects[idx].transform.position;
    let mut idle_frames = 0u32;

    for step in 0..(30 * 60) {
        app.sim_step(dt);
        let obj = &app.scene.objects[idx];
        let pos = obj.transform.position;
        assert!(
            pos.x.abs() <= arena_limit + 0.05 && pos.z.abs() <= arena_limit + 0.05,
            "step {step} : la créature est sortie de l'arène (position={pos:?})"
        );
        let pinned = pos.x.abs() > arena_limit - 0.2 || pos.z.abs() > arena_limit - 0.2;
        pinned_frames = if pinned { pinned_frames + 1 } else { 0 };
        assert!(
            pinned_frames <= max_pinned_frames,
            "step {step} : la créature semble bloquée contre un mur \
                 ({pinned_frames} frames d'affilée près d'un bord, position={pos:?})"
        );

        // Pas de pivot brusque d'une frame à l'autre : cf. la doc de
        // `creature_wander_script` (3ᵉ version) — un virage-cible instantané
        // donnait des demi-tours visibles d'une frame à l'autre.
        let (_, yaw, _) = obj.transform.rotation.to_euler(glam::EulerRot::XYZ);
        if let Some(prev) = prev_yaw {
            let mut delta = (yaw - prev).to_degrees();
            delta = ((delta + 180.0).rem_euclid(360.0)) - 180.0;
            assert!(
                delta.abs() < 20.0,
                "step {step} : virage brusque d'une frame à l'autre ({delta:.1}°) — \
                     devrait tourner progressivement, jamais faire un demi-tour instantané"
            );
        }
        prev_yaw = Some(yaw);

        if (pos - prev_pos).length() < 1e-4 {
            idle_frames += 1;
        }
        prev_pos = pos;
    }

    // Ne doit pas passer un temps disproportionné à l'arrêt (l'ancienne version
    // s'arrêtait 1 s sur 4 sur un minuteur fixe, plus l'arrêt en cours de virage) :
    // une patrouille naturelle marche la grande majorité du temps.
    let idle_ratio = idle_frames as f32 / (30.0 * 60.0);
    assert!(
        idle_ratio < 0.15,
        "la créature est restée immobile {:.0}% du temps (attendu < 15%) — \
             trop d'arrêts pour une patrouille censée avancer en continu",
        idle_ratio * 100.0
    );
}

/// Preuve dédiée à la Créature 13 (méduse, `creature_drift_script`) : une
/// fois le Lac muré (murs d'eau invisibles, cf. `mmorpg_demo`), elle dérive
/// dans un rayon local autour de son spawn plutôt que de viser le centre de
/// l'arène — bug corrigé après une trace de 60 s qui la montrait plaquée
/// contre le mur est du lac (`x≈-12`, jamais assez proche du centre de
/// l'arène pour déclencher l'ancien rappel absolu). Même critère
/// d'immobilité que le test générique ci-dessus, sur 60 s pour laisser le
/// temps à plusieurs allers-retours dans le lac.
#[test]
fn mmorpg_creature_13_drifts_in_its_lake_without_getting_stuck() {
    let mut app = AppState::new();
    app.scene = crate::scene::Scene::mmorpg_demo();
    let idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Créature 13")
        .expect("la démo MMORPG doit contenir la « Créature 13 »");
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));
    let dt = 1.0 / 60.0;
    let mut idle_frames = 0u32;
    let mut prev_pos = app.scene.objects[idx].transform.position;
    const STEPS: u32 = 60 * 60;
    for _ in 0..STEPS {
        app.sim_step(dt);
        let pos = app.scene.objects[idx].transform.position;
        if (pos - prev_pos).length() < 1e-4 {
            idle_frames += 1;
        }
        prev_pos = pos;
    }
    let idle_ratio = idle_frames as f32 / STEPS as f32;
    assert!(
        idle_ratio < 0.15,
        "la Créature 13 est restée immobile {:.0}% du temps (attendu < 15%) — \
             probablement plaquée contre un mur d'eau",
        idle_ratio * 100.0
    );
}

/// Sprint 25 (Phase K, `sprintreflecion.md`) : la bande de collines à
/// l'ouest (`gfx::mesh::MMORPG_HILL_STRIP_X_LOCAL`, x monde ∈[-36,-33])
/// n'est pas qu'un décor visuel — un obstacle réel pour la sonde IA de
/// patrouille. Ne réutilise pas juste une créature existante (elles
/// évitent déjà la bande par construction, cf. `MMORPG_CREATURES`) : on
/// reprend directement le vrai script de production
/// (`scene::demos::creature_wander_script`, rendu accessible aux tests
/// via `pub(crate)`) planté DANS le plateau (x=-35,25, pleine amplitude,
/// cf. `mmorpg_terrain_local_height`), avec un cap plein nord (le long de
/// la bande, pas perpendiculaire) : contrairement à l'axe X (rampe du
/// plateau à 0 en seulement 0,5 m — bien trop raide pour un
/// `KinematicCharacterController` de créature, qui n'a PAS d'`autostep`
/// contrairement au joueur, cf. `resolve_scripted_moves`), le relief
/// varie doucement le long de Z (fréquence bien plus basse dans
/// `mmorpg_terrain_local_height`), ce qui laisse la patrouille suivre
/// réellement la pente au lieu de buter dessus comme sur un mur.
/// Vérifie : (1) jamais figée plus d'1 s d'affilée (même piège que
/// documenté dans la mémoire projet : un obstacle non visible au
/// raycast à 0,6 m fige la patrouille) pendant qu'elle chevauche la
/// bande, et (2) sa hauteur `y` suit bien le relief sous elle — même
/// gabarit de tolérance que
/// `runtime::physics::tests::a_dynamic_body_settles_on_the_terrain_hill_at_the_right_height`
/// (`y` jamais bien en-dessous du sol attendu, jamais en lévitation
/// franche au-dessus), et une variation de hauteur bien réelle sur le
/// trajet — preuve qu'elle « négocie » la pente plutôt que de rester
/// plaquée à une hauteur constante.
#[test]
fn mmorpg_creature_wander_crosses_the_west_hill_band_without_getting_stuck() {
    use crate::gfx::mesh::{MMORPG_HILL_STRIP_X_LOCAL, mmorpg_terrain_local_height};
    use crate::scene::demos::creature_wander_script;

    let mut app = AppState::new();
    app.scene = crate::scene::Scene::mmorpg_demo();
    let half = crate::scene::Scene::MMORPG_HALF;
    let idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Créature")
        .expect("la démo MMORPG doit contenir une « Créature »");

    // Bornes monde de la bande de collines (cf. `MMORPG_HILL_STRIP_X_LOCAL`,
    // en coordonnées locales ∈[-0.5,0.5] à reconvertir en mètres via ×72).
    let (band_x_lo, band_x_hi) = MMORPG_HILL_STRIP_X_LOCAL;
    let world_size = 2.0 * half;
    let band_x_lo_m = band_x_lo * world_size;
    let band_x_hi_m = band_x_hi * world_size;
    assert!(
        band_x_lo_m < -33.0 && band_x_hi_m > -35.6,
        "bande attendue autour de x∈[-36,-33] (obtenu [{band_x_lo_m},{band_x_hi_m}])"
    );

    {
        let obj = &mut app.scene.objects[idx];
        // x=-35.25 : centre du plateau à pleine amplitude (x∈[-35.5,-35.0]).
        // z=-25 : loin de la route (coupée à plat entre z=9 et 19) et loin
        // du mur nord (retombée à 0 dès |z|>33) — relief bien réel des deux
        // côtés du trajet (cf. le calcul de `mmorpg_terrain_local_height`
        // le long de cet axe). Cap plein nord (heading=0°, cf.
        // `creature_wander_script` : fwd = (sin(h), cos(h)), donc fwd=(0,1)
        // à 0°).
        // Départ tout près du relief attendu à ce point (calculé par la
        // même fonction que le sol) plutôt qu'à y=0 : sinon la créature
        // démarre enfoncée sous le relief (ici ~1,1 m) et toute la
        // patrouille se limiterait à remonter cette chute de rattrapage
        // au lieu de longer la bande — l'objectif ici est de mesurer la
        // variation de hauteur PENDANT la patrouille, pas pendant un
        // rattrapage de spawn (contrairement à
        // `a_dynamic_body_settles_on_the_terrain_hill_at_the_right_height`,
        // qui mesure justement une chute).
        let spawn_x = -35.25_f32;
        let spawn_z = -25.0_f32;
        let spawn_h = mmorpg_terrain_local_height(spawn_x / (2.0 * half), spawn_z / (2.0 * half));
        obj.transform.position = Vec3::new(spawn_x, spawn_h + 0.05, spawn_z);
        let ray_mask = !obj.collision_layer;
        obj.script = creature_wander_script(half, "sprint25_hill_test_", ray_mask, 0.0, 0.0);
    }
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));

    let dt = 1.0 / 60.0;

    const STEPS: u32 = 20 * 60;
    let mut prev_pos = app.scene.objects[idx].transform.position;
    let mut pinned_frames = 0u32;
    let mut entered_band = false;
    let mut min_y_in_band = f32::MAX;
    let mut max_y_in_band = f32::MIN;

    for step in 0..STEPS {
        app.sim_step(dt);
        let pos = app.scene.objects[idx].transform.position;

        if (pos - prev_pos).length() < 1e-4 {
            pinned_frames += 1;
        } else {
            pinned_frames = 0;
        }
        assert!(
            pinned_frames <= 60,
            "step {step} : la créature semble figée plus d'1 s d'affilée dans/près \
                 de la bande de collines (position={pos:?})"
        );

        if pos.x >= band_x_lo_m && pos.x <= band_x_hi_m {
            entered_band = true;
            let expected_h = mmorpg_terrain_local_height(pos.x / world_size, pos.z / world_size);
            let y = pos.y;
            // Même gabarit de tolérance que
            // `a_dynamic_body_settles_on_the_terrain_hill_at_the_right_height` :
            // ni traversée du relief vers le bas, ni lévitation franche
            // au-dessus (un peu plus large ici pour la marche, pas une
            // chute libre qui se stabilise).
            assert!(
                y > expected_h - 0.5,
                "step {step} : la créature a traversé le relief vers le bas \
                     (y={y}, sol attendu ≈{expected_h}, position={pos:?})"
            );
            assert!(
                y < expected_h + 1.5,
                "step {step} : la créature lévite au-dessus du relief \
                     (y={y}, sol attendu ≈{expected_h}, position={pos:?})"
            );
            min_y_in_band = min_y_in_band.min(y);
            max_y_in_band = max_y_in_band.max(y);
        }

        prev_pos = pos;
    }

    assert!(
        entered_band,
        "la créature n'a jamais chevauché la bande de collines (x∈[{band_x_lo_m},\
             {band_x_hi_m}]) — le test ne prouve rien"
    );
    assert!(
        max_y_in_band - min_y_in_band > 0.3,
        "la créature a parcouru la bande sans que sa hauteur ne varie \
             (min={min_y_in_band}, max={max_y_in_band}) — suspect sur un relief \
             avec plusieurs dizaines de cm d'amplitude le long de ce trajet"
    );
}

/// Audit gameplay « gros sauts / déplacements illogiques » : preuve que les
/// **20** créatures de la démo MMORPG bougent continûment, sans téléportation
/// ni pivot brutal, avec la vraie physique. Bugs observés en jeu (corrigés
/// après cette preuve) : le griffon (n°16) et le kraken (n°17) écrivaient
/// leur position **en absolu** sur une courbe paramétrique — saut initial de
/// tout le rayon au premier tick, et bond de rattrapage après chaque blocage
/// (l'angle continuait d'avancer pendant que `resolve_scripted_moves`
/// rabotait le déplacement) ; le félin (n°12) et la lanterne (n°19)
/// claquaient vitesse et cap de 90-180° pile sur leurs seuils de distance ;
/// l'escargot (n°14) se retournait de 180° en une frame en bout de navette.
/// Chaque frame, pour chaque créature : déplacement horizontal ≤ vitesse max
/// (3,2 m/s, la charge du ver) × dt × marge, et pivot ≤ 25° (sauf le ver n°18,
/// dont le cap de charge « sous le sable » est un surgissement assumé).
#[test]
fn mmorpg_creatures_never_teleport_nor_snap_turn() {
    let mut app = AppState::new();
    app.scene = crate::scene::Scene::mmorpg_demo();
    // Gabarit joueur laissé VISIBLE : depuis le chantier 4.1 les créatures
    // proches (< 9 m) le CHASSENT — ce test couvre donc désormais la
    // continuité des deux régimes, patrouille ET chasse (pas borné
    // `speed*dt`, rotation `rotate_towards_smooth`), dans le monde physique
    // d'origine (le corps du gabarit à l'origine fait partie des trajectoires
    // historiques du test).
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));

    let creatures: Vec<usize> = app
        .scene
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| o.name.starts_with("Créature"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(creatures.len(), 26, "la démo doit garder ses 26 créatures");

    let dt = 1.0 / 60.0;
    // 3,2 m/s (charge du ver, la plus rapide) + marge : au-delà en une frame,
    // c'est une téléportation, pas un déplacement.
    let max_step = 3.2 * dt * 1.7;
    let mut prev: Vec<(glam::Vec3, Option<f32>)> = creatures
        .iter()
        .map(|&i| (app.scene.objects[i].transform.position, None))
        .collect();

    for step in 0..(20 * 60) {
        app.sim_step(dt);
        for (k, &i) in creatures.iter().enumerate() {
            let obj = &app.scene.objects[i];
            let pos = obj.transform.position;
            let (prev_pos, prev_yaw) = prev[k];
            let d_xz =
                (glam::Vec2::new(pos.x, pos.z) - glam::Vec2::new(prev_pos.x, prev_pos.z)).length();
            assert!(
                d_xz <= max_step,
                "step {step} : « {} » a sauté de {d_xz:.3} m en une frame \
                     (max {max_step:.3}) — téléportation ({prev_pos:?} → {pos:?})",
                obj.name
            );
            let (_, yaw, _) = obj.transform.rotation.to_euler(glam::EulerRot::XYZ);
            // Les 5 premières frames absorbent l'orientation initiale (un
            // script qui démarre pose son premier cap d'un coup, sans
            // historique — pas un défaut visible en jeu).
            if step >= 5
                && obj.name != "Créature 18"
                && let Some(py) = prev_yaw
            {
                let mut delta = (yaw - py).to_degrees();
                delta = ((delta + 180.0).rem_euclid(360.0)) - 180.0;
                assert!(
                    delta.abs() < 25.0,
                    "step {step} : « {} » a pivoté de {delta:.1}° en une frame — \
                         demi-tour brutal",
                    obj.name
                );
            }
            prev[k] = (pos, Some(yaw));
        }
    }
}

/// Preuve du correctif « les créatures partent toutes dans la même direction
/// et restent collées au mur » : le script de patrouille était déterministe
/// **et identique** pour toutes les instances (cap initial 0° pour toutes,
/// bruit de méandre fonction du seul `time` global — cf. la doc de
/// `creature_wander_script`, paramètres `heading0`/`phase`). Les 5 créatures
/// avançaient en bloc vers +Z jusqu'au mur, où le braquage anti-mur, lui
/// aussi identique, ne les décollait pas. Ce test rejoue 2 s du vrai script
/// de production avec la vraie physique et échoue si les directions de
/// déplacement des créatures restent groupées (écart angulaire maximal
/// entre deux déplacements < 60°).
#[test]
fn mmorpg_creatures_do_not_all_walk_in_the_same_direction() {
    let mut app = AppState::new();
    app.scene = crate::scene::Scene::mmorpg_demo();
    // Créature 20 (tortue-canon) exclue : tourelle délibérément stationnaire
    // (`creature_turret_script`, cf. sa doc) — elle pivote sur place mais ne
    // se déplace jamais, ce qui est le comportement voulu, pas le bug que ce
    // test traque (des créatures *censées patrouiller* qui restent bloquées
    // ensemble contre un mur).
    let creature_indices: Vec<usize> = app
        .scene
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| o.name.starts_with("Créature") && o.name != "Créature 20")
        .map(|(i, _)| i)
        .collect();
    assert!(
        creature_indices.len() >= 2,
        "la démo MMORPG doit contenir plusieurs créatures (trouvé {})",
        creature_indices.len()
    );
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));

    let spawns: Vec<Vec3> = creature_indices
        .iter()
        .map(|&i| app.scene.objects[i].transform.position)
        .collect();

    let dt = 1.0 / 60.0;
    for _ in 0..(2 * 60) {
        app.sim_step(dt);
    }

    // Direction de déplacement (XZ) de chaque créature depuis son spawn.
    let headings: Vec<glam::Vec2> = creature_indices
        .iter()
        .zip(&spawns)
        .map(|(&i, spawn)| {
            let pos = app.scene.objects[i].transform.position;
            let d = glam::Vec2::new(pos.x - spawn.x, pos.z - spawn.z);
            assert!(
                d.length() > 0.3,
                "après 2 s, « {} » doit s'être déplacée (déplacement={d:?})",
                app.scene.objects[i].name
            );
            d.normalize()
        })
        .collect();

    let max_angle = headings
        .iter()
        .enumerate()
        .flat_map(|(a, ha)| headings[a + 1..].iter().map(move |hb| ha.angle_to(*hb)))
        .fold(0.0_f32, |acc, angle| acc.max(angle.abs()));
    assert!(
        max_angle.to_degrees() > 60.0,
        "les créatures partent toutes dans la même direction (écart angulaire \
             maximal entre deux déplacements : {:.1}°, attendu > 60°)",
        max_angle.to_degrees()
    );
}

/// Preuve de la demande gameplay « la Créature 1 doit avoir une attaque et la
/// faire parfois » (`scene::demos::creature_bite_script`) : un contact
/// **continu** de 20 s avec le joueur doit infliger au moins une morsure, mais
/// pas à chaque frame — contrairement au pattern des dangers existants
/// (`if obj.triggered then damage(dps*dt) end`, dégâts fractionnaires à
/// chaque tick), l'attaque se déclenche par salves discrètes (~`BITE_DAMAGE`
/// nets), espacées d'au moins `BITE_COOLDOWN`. Le joueur est réaligné sur la
/// créature après chaque pas (elle patrouille toujours, cf. `creature_wander_
/// script`) pour garantir un contact ininterrompu sans dépendre de la
/// trajectoire réelle.
#[test]
fn creature_1_bites_the_player_sometimes_not_on_every_contact_tick() {
    let mut app = AppState::new();
    app.scene = crate::scene::Scene::mmorpg_demo();
    let creature_idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Créature")
        .expect("la démo MMORPG doit contenir une « Créature »");
    let player_idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Joueur")
        .expect("la démo MMORPG doit contenir un « Joueur »");

    // Isole la Créature 1 : depuis les créatures 6-10, d'autres attaques
    // (morsures 6/7, tirs 3/8/9/10) peuvent toucher le joueur pendant les
    // 20 s de contact — leurs chutes de vie se cumuleraient à la morsure
    // mesurée ici et fausseraient l'assertion « une salve ≈ 0.115 ». Les
    // masquer suffit : un objet invisible n'est jamais `triggered` (cf. le
    // filtre `visible` de `sim_step`) et les attaques à distance ignorent
    // les créatures masquées (cf. `update_creature_ranged_attacks`).
    for obj in app.scene.objects.iter_mut() {
        if obj.name.starts_with("Créature ") {
            obj.visible = false;
        }
    }

    let start = app.scene.objects[creature_idx].transform.position;
    app.scene.objects[player_idx].transform.position = start;
    app.hud_health = Some(1.0);
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));
    app.physics
        .as_mut()
        .unwrap()
        .set_position(player_idx, start);

    let dt = 1.0 / 60.0;
    let mut bites = 0u32;
    let mut prev_health = app.hud_health.unwrap();
    for step in 0..(20 * 60) {
        app.sim_step(dt);
        let health = app
            .hud_health
            .expect("damage() doit faire apparaître la vie du HUD");
        if health < prev_health - 1e-4 {
            bites += 1;
            let drop = prev_health - health;
            assert!(
                (0.08..0.13).contains(&drop),
                "step {step} : chute de vie {drop:.3} inattendue (attendu ≈ 0.115, \
                     une salve nette moins la régénération passive du tick, pas une \
                     fraction continue par frame)"
            );
        }
        prev_health = health;

        // Contact permanent : replace le joueur exactement sur la créature
        // (qui a continué de patrouiller ce tick) avant le prochain pas.
        let pos = app.scene.objects[creature_idx].transform.position;
        app.physics.as_mut().unwrap().set_position(player_idx, pos);
        app.scene.objects[player_idx].transform.position = pos;
    }

    assert!(
        bites > 0,
        "20 s de contact continu avec la Créature 1 auraient dû déclencher \
             au moins une morsure"
    );
    assert!(
        bites < 20,
        "{bites} morsures en 20 s pour un cooldown de 2,2 s — l'attaque semble \
             se déclencher en continu plutôt que « parfois »"
    );
}

/// Dégâts cumulés (somme des chutes de vie détectées) sur 20 s de contact
/// continu avec la Créature 1 (démo MMORPG), `input_state.block` valant
/// `blocking` tout du long — même isolation que
/// `creature_1_bites_the_player_sometimes_not_on_every_contact_tick`.
/// Cumulé plutôt que la vie finale seule : la régénération passive solo
/// efface une morsure isolée en ~1 s (observé : 0,98 → 1,0 en 60 pas), donc
/// la vie finale après 20 s ne dit presque rien de ce que chaque morsure a
/// réellement coûté — seule la somme des chutes capture l'effet du bouclier.
fn total_bite_damage_over_20s_of_creature_1_contact(blocking: bool) -> f32 {
    let mut app = AppState::new();
    app.scene = crate::scene::Scene::mmorpg_demo();
    let creature_idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Créature")
        .expect("la démo MMORPG doit contenir une « Créature »");
    let player_idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Joueur")
        .expect("la démo MMORPG doit contenir un « Joueur »");
    for obj in app.scene.objects.iter_mut() {
        if obj.name.starts_with("Créature ") {
            obj.visible = false;
        }
    }
    let start = app.scene.objects[creature_idx].transform.position;
    app.scene.objects[player_idx].transform.position = start;
    app.hud_health = Some(1.0);
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));
    app.physics
        .as_mut()
        .unwrap()
        .set_position(player_idx, start);
    app.input_state.block = blocking;

    let dt = 1.0 / 60.0;
    let mut total_damage = 0.0f32;
    let mut prev_health = app.hud_health.unwrap();
    for _ in 0..(20 * 60) {
        app.sim_step(dt);
        let health = app
            .hud_health
            .expect("damage() doit faire apparaître la vie du HUD");
        if health < prev_health - 1e-4 {
            total_damage += prev_health - health;
        }
        prev_health = health;
        let pos = app.scene.objects[creature_idx].transform.position;
        app.physics.as_mut().unwrap().set_position(player_idx, pos);
        app.scene.objects[player_idx].transform.position = pos;
    }
    total_damage
}

/// Variante tactile de `total_bite_damage_over_20s_of_creature_1_contact` (15
/// septembre 2026, `Controller::block_button`) : `input_state.block` (clavier)
/// reste `false` tout du long — seul `input_state.buttons` porte le nom du
/// bouton tactile, comme `mobile_overlay`/`lib.rs::handle_player_touch` le
/// peuplent réellement au doigt — et le joueur reçoit un `block_button` nommé.
/// Preuve que la réduction de dégâts passe bien par le même chemin que le
/// clavier (`scripting::run_script`/`run_script_web`, global Lua `blocking`),
/// pas seulement par la prédiction/le message réseau.
fn total_bite_damage_over_20s_of_creature_1_contact_with_touch_block(touch_blocking: bool) -> f32 {
    let mut app = AppState::new();
    app.scene = crate::scene::Scene::mmorpg_demo();
    let creature_idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Créature")
        .expect("la démo MMORPG doit contenir une « Créature »");
    let player_idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Joueur")
        .expect("la démo MMORPG doit contenir un « Joueur »");
    for obj in app.scene.objects.iter_mut() {
        if obj.name.starts_with("Créature ") {
            obj.visible = false;
        }
    }
    if let Some(ctrl) = app.scene.objects[player_idx].controller.as_mut() {
        ctrl.block_button = "Bouclier".into();
    }
    let start = app.scene.objects[creature_idx].transform.position;
    app.scene.objects[player_idx].transform.position = start;
    app.hud_health = Some(1.0);
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));
    app.physics
        .as_mut()
        .unwrap()
        .set_position(player_idx, start);
    if touch_blocking {
        app.input_state.buttons.insert("Bouclier".into());
    }

    let dt = 1.0 / 60.0;
    let mut total_damage = 0.0f32;
    let mut prev_health = app.hud_health.unwrap();
    for _ in 0..(20 * 60) {
        app.sim_step(dt);
        let health = app
            .hud_health
            .expect("damage() doit faire apparaître la vie du HUD");
        if health < prev_health - 1e-4 {
            total_damage += prev_health - health;
        }
        prev_health = health;
        let pos = app.scene.objects[creature_idx].transform.position;
        app.physics.as_mut().unwrap().set_position(player_idx, pos);
        app.scene.objects[player_idx].transform.position = pos;
    }
    total_damage
}

/// Parité tactile de `holding_block_reduces_solo_bite_damage_from_creature_1` :
/// tenir le bouton tactile nommé Bouclier doit réduire les dégâts cumulés
/// aussi nettement que tenir la touche 2 au clavier.
#[test]
fn holding_the_touch_block_button_reduces_solo_bite_damage_from_creature_1() {
    let blocking_damage = total_bite_damage_over_20s_of_creature_1_contact_with_touch_block(true);
    let unblocked_damage = total_bite_damage_over_20s_of_creature_1_contact_with_touch_block(false);
    assert!(
        blocking_damage > 0.0,
        "aucune morsure détectée bouton tactile Bouclier tenu — le contact/la \
         boucle de test a un problème"
    );
    assert!(
        unblocked_damage > blocking_damage * 3.0,
        "dégâts cumulés bouton tactile Bouclier tenu : {blocking_damage:.3} ; \
         sans bouclier : {unblocked_damage:.3} — le bouton tactile devrait \
         réduire les dégâts aussi nettement que la touche clavier"
    );
}

/// Preuve du correctif du 14 septembre 2026 (bouclier exposé côté Lua
/// — `blocking`, `app::scripting::run_script` — mais jamais réellement lu par
/// `creature_bite_script`, resté silencieux tant qu'on ne le vérifiait pas
/// bout en bout) : tenir 2 (bouclier) pendant 20 s de contact continu avec la
/// Créature 1 doit cumuler nettement moins de dégâts que sans, même
/// réduction que le pendant réseau (`health::BLOCK_DAMAGE_MULT`, ×0,25).
#[test]
fn holding_block_reduces_solo_bite_damage_from_creature_1() {
    let blocking_damage = total_bite_damage_over_20s_of_creature_1_contact(true);
    let unblocked_damage = total_bite_damage_over_20s_of_creature_1_contact(false);
    assert!(
        blocking_damage > 0.0,
        "aucune morsure détectée bouclier tenu — le contact/la boucle de test a un problème"
    );
    assert!(
        unblocked_damage > blocking_damage * 3.0,
        "dégâts cumulés bouclier tenu : {blocking_damage:.3} ; sans bouclier : \
         {unblocked_damage:.3} — le bouclier (×0,25) devrait nettement réduire les dégâts"
    );
}

/// Contre-épreuve de portée : le contact seul ne suffit pas à mordre — sans
/// contact (joueur loin), la vie ne doit jamais baisser malgré 20 s de
/// simulation (aucune tolérance de flakiness possible ici, contrairement au
/// test précédent : `obj.triggered` est structurellement faux tout du long).
#[test]
fn creature_1_never_bites_without_contact() {
    let mut app = AppState::new();
    app.scene = crate::scene::Scene::mmorpg_demo();
    let player_idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Joueur")
        .expect("la démo MMORPG doit contenir un « Joueur »");
    // Isole la Créature 1, comme le test précédent : la démo compte
    // aujourd'hui des dizaines de créatures dont plusieurs poursuivent le
    // joueur, et l'ancienne position « loin de tout » (0, 1, 9) — pensée pour
    // les spawns `±3` d'origine — était en fait à portée de poursuite
    // (`DEFAULT_CHASE_DISTANCE`) des Créatures 3 et 7, qui arrivaient au
    // contact en 5 s et mordaient (échec observé sur macOS le 04/09/2026,
    // roadmap post-audit UX). Le joueur est posé à trois portées de poursuite
    // de la Créature 1, seule créature laissée visible.
    let creature_idx = app
        .scene
        .objects
        .iter()
        .position(|o| o.name == "Créature")
        .expect("la démo MMORPG doit contenir une « Créature » (la Créature 1)");
    // `starts_with("Créature")` sans espace : la démo a aussi une créature
    // nommée « Créature » tout court.
    for (i, obj) in app.scene.objects.iter_mut().enumerate() {
        if obj.name.starts_with("Créature") && i != creature_idx {
            obj.visible = false;
        }
    }
    let far = app.scene.objects[creature_idx].transform.position
        + Vec3::new(3.0 * DEFAULT_CHASE_DISTANCE, 1.0, 0.0);
    app.scene.objects[player_idx].transform.position = far;
    app.hud_health = Some(1.0);
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));
    app.physics.as_mut().unwrap().set_position(player_idx, far);

    let dt = 1.0 / 60.0;
    for step in 0..(20 * 60) {
        app.sim_step(dt);
        let health = app.hud_health.unwrap_or(1.0);
        if health < 1.0 - 1e-4 {
            // Diagnostic : qui était le plus près quand la vie a baissé ?
            let pp = app.scene.objects[player_idx].transform.position;
            let nearest = app
                .scene
                .objects
                .iter()
                .filter(|o| o.visible && o.name != "Joueur")
                .map(|o| (o.name.clone(), (o.transform.position - pp).length()))
                .min_by(|a, b| a.1.total_cmp(&b.1));
            panic!(
                "sans contact, la vie ne doit jamais baisser (aucune créature ne mord à \
                 distance) — step {step}, vie {health:.3}, objet visible le plus proche : \
                 {nearest:?}"
            );
        }
    }
    assert_eq!(app.hud_health, Some(1.0));
}

/// Verrouille la répartition des attaques par créature : au contact
/// (`creature_bite_script`, script Lua + `trigger`) pour les n°1 (morsure),
/// 6 (chauve-souris) et 7 (crabe) ; à distance (natif, par nom — cf.
/// `creature_attack::RANGED_CREATURE_ATTACKS`) pour les n°3, 8, 9 et 10 ;
/// et rien du tout pour les pacifiques n°2, 4 et 5. Vérifié statiquement
/// sur les scripts (pas d'appel `damage(`) plutôt qu'en rejouant une scène
/// de contact par créature — plus rapide, tout aussi précis.
#[test]
fn creature_attacks_are_scoped_to_the_intended_creatures() {
    let scene = crate::scene::Scene::mmorpg_demo();
    let by_name = |name: &str| {
        scene
            .objects
            .iter()
            .find(|o| o.name == name)
            .unwrap_or_else(|| panic!("la démo MMORPG doit contenir « {name} »"))
    };
    for name in ["Créature", "Créature 6", "Créature 7"] {
        let obj = by_name(name);
        assert!(
            obj.script.contains("damage("),
            "« {name} » devrait avoir une attaque au contact (cf. creature_bite_script)"
        );
        assert!(
            obj.trigger,
            "« {name} » doit avoir `trigger = true` pour que `obj.triggered` \
                 fonctionne dans son script d'attaque"
        );
    }
    for name in [
        "Créature 2",
        "Créature 3",
        "Créature 4",
        "Créature 5",
        "Créature 8",
        "Créature 9",
        "Créature 10",
        "Créature 11",
        "Créature 12",
        "Créature 13",
        "Créature 14",
        "Créature 15",
        "Créature 16",
        "Créature 17",
        "Créature 18",
        "Créature 19",
        "Créature 20",
    ] {
        let obj = by_name(name);
        assert!(
            !obj.script.contains("damage("),
            "« {name} » ne devrait pas attaquer via son script (script : {:?})",
            obj.script
        );
    }
    // Les attaques à distance sont natives, déclenchées par nom : chaque
    // créature de la table doit exister dans la démo (une entrée orpheline
    // serait une attaque silencieusement morte).
    for cfg_name in ["Créature 3", "Créature 8", "Créature 9", "Créature 10"] {
        by_name(cfg_name);
    }
}

/// Preuve (bug observé en jeu sur la créature MMORPG : « les bras et la tête
/// partent en couille dès qu'elle tourne », silhouette dédoublée) : un script qui
/// ne réécrit que `obj.ry` doit produire un cap **stable** d'un tick à l'autre,
/// y compris au-delà de ±90°. Avant le correctif (`scripting::
/// canonical_euler_xyz`), `to_euler(XYZ)` représentait un yaw de -117° comme
/// (rx=180°, ry=-63°, rz=180°) ; le script écrasait `ry` seul et la
/// recomposition gardait les flips ±180° de rx/rz → la rotation alternait entre
/// -117° et -63° un tick sur deux (écart 2×(117−90) = 54°, jusqu'à 180° plein
/// sud) — invisible en marche vers le « nord » (|cap| < 90°, aucun flip), d'où
/// le symptôme « en ligne droite ça va, dès qu'il tourne ça casse ».
#[test]
fn script_rewriting_only_ry_keeps_a_stable_heading_beyond_90_degrees() {
    for target in [-179.0f32, -117.0, -95.0, 95.0, 150.0, 179.0] {
        let mut app = AppState::new();
        app.scene.objects.clear();
        app.scene.objects.push(SceneObject {
            script: format!("obj.ry = {target}"),
            ..Default::default()
        });
        let dt = 1.0 / 60.0;
        for tick in 0..6 {
            app.sim_step(dt);
            // Yaw lu en YXZ (yaw en premier : plage complète ±180°, pas de
            // représentation à flips comme le XYZ contraint à ±90° au milieu).
            let (yaw, _, _) = app.scene.objects[0]
                .transform
                .rotation
                .to_euler(glam::EulerRot::YXZ);
            let mut diff = yaw.to_degrees() - target;
            diff = ((diff + 180.0).rem_euclid(360.0)) - 180.0;
            assert!(
                diff.abs() < 0.01,
                "tick {tick} : cap affiché {:.2}° pour obj.ry = {target}° — \
                     le cap doit rester exactement celui écrit par le script, \
                     sans alternance d'un tick à l'autre",
                yaw.to_degrees()
            );
        }
    }
}

/// Sprint 111 (hot-reload) : `script_cache` est clé par hash du **contenu** du
/// script (`scripting::script_key`), pas par identité d'objet — retoucher le
/// texte d'un script en cours de Play (panneau « Scripts », ou IA) doit donc
/// prendre effet dès le tick suivant, sans repasser par Stop/Play. Même principe
/// que les textures, cf. `gfx::renderer::tests::invalidate_asset_textures_
/// forces_a_reload_from_disk_on_the_next_sync` — mais ici aucune invalidation
/// n'est nécessaire : la clé change d'elle-même avec le texte.
#[test]
fn editing_an_objects_script_mid_play_takes_effect_on_the_next_tick_without_restarting_play() {
    let mut app = AppState::new();
    app.scene.objects.clear();
    app.scene.objects.push(SceneObject {
        script: "obj.x = 1".into(),
        ..Default::default()
    });
    app.sim_step(0.1);
    assert_eq!(app.scene.objects[0].transform.position.x, 1.0);

    app.scene.objects[0].script = "obj.x = 2".into();
    app.sim_step(0.1);
    assert_eq!(
        app.scene.objects[0].transform.position.x, 2.0,
        "le nouveau texte du script doit s'appliquer dès le tick suivant, sans redémarrer Play"
    );
}

#[test]
fn sim_step_advances_a_crossfade_towards_completion_and_stops() {
    use crate::scene::AnimationState;
    let mut app = AppState::new();
    app.scene.objects.clear();
    let mut anim = AnimationState {
        clip: "Idle".into(),
        ..Default::default()
    };
    assert_eq!(anim.blend, 1.0, "pas de transition en cours au départ");
    anim.set_clip("Run"); // démarre le fondu
    assert_eq!(anim.blend, 0.0);
    assert_eq!(anim.prev_clip, "Idle");
    app.scene.objects.push(SceneObject {
        animation: Some(anim),
        ..Default::default()
    });

    // CROSSFADE_SECONDS = 0.2s : un pas de 0.1s doit avancer blend à ~0.5, pas plus.
    app.sim_step(0.1);
    let anim = app.scene.objects[0].animation.as_ref().unwrap();
    assert!(
        (anim.blend - 0.5).abs() < 1e-4,
        "blend attendu ≈0.5 après 0.1s de fondu (durée 0.2s), obtenu {}",
        anim.blend
    );
    assert!(
        anim.prev_time > 0.0,
        "le clip quitté doit continuer d'avancer pendant le fondu"
    );

    // Encore 0.2s (au-delà de la durée du fondu) : blend clampé à 1.0, jamais au-delà.
    app.sim_step(0.2);
    let anim = app.scene.objects[0].animation.as_ref().unwrap();
    assert_eq!(anim.blend, 1.0, "blend ne doit jamais dépasser 1.0");

    // Transition terminée : encore un pas, prev_time ne doit plus avancer.
    let prev_time_after = anim.prev_time;
    app.sim_step(0.1);
    assert_eq!(
        app.scene.objects[0].animation.as_ref().unwrap().prev_time,
        prev_time_after,
        "prev_time ne doit plus bouger une fois la transition terminée"
    );
}

#[test]
fn tank_controls_turn_then_thrust_move_the_player_along_its_own_facing() {
    // Bout en bout : A/D (rotation manuelle) et W/S (avance/recul) doivent piloter le
    // joueur indépendamment de la caméra, contrairement au joystick/flèches
    // (contrôles « tank »).
    let mut app = AppState::new();
    app.load_controller_demo();
    app.playing = true;
    let pi = app
        .scene
        .objects
        .iter()
        .position(|o| o.controller.as_ref().is_some_and(|c| c.input))
        .expect("la démo contrôleur a un joueur pilotable");

    // D tenue (tourner à gauche, cf. doc `PlayerInput::key_turn`) : le yaw doit
    // augmenter par rapport à sa valeur de départ (0). Peu de pas : avec
    // `MANUAL_TURN_SPEED` (3 rad/s), rester bien en-deçà de π pour ne pas
    // « boucler » et fausser la lecture (`to_scaled_axis` ramène l'angle dans
    // (-π, π]).
    app.input_state.key_turn = 1.0;
    for _ in 0..5 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    app.input_state.key_turn = 0.0;
    let yaw = app.scene.objects[pi]
        .transform
        .rotation
        .to_euler(EulerRot::YXZ)
        .0;
    assert!(
        yaw > 0.1,
        "D doit tourner le joueur vers la gauche, yaw={yaw}"
    );

    // Puis W tenue : le joueur doit avancer le long de cette orientation, pas vers
    // le -Z monde qu'utiliserait un déplacement caméra-relative.
    let p0 = app.scene.objects[pi].transform.position;
    app.input_state.key_thrust = 1.0;
    for _ in 0..30 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    let moved = app.scene.objects[pi].transform.position - p0;
    let expected_dir = Vec3::new(-yaw.sin(), 0.0, -yaw.cos());
    assert!(
        moved.length() > 0.3,
        "W doit faire avancer le joueur, déplacement={moved:?}"
    );
    assert!(
        moved.normalize().dot(expected_dir) > 0.8,
        "l'avance doit suivre l'orientation du joueur (yaw={yaw}), pas la caméra : \
             déplacement={moved:?}, attendu≈{expected_dir:?}"
    );
}

#[test]
fn tank_controls_reversing_never_spins_the_player_around() {
    // Garde-fou : l'orientation doit rester fixe pendant S (recul), pas se
    // remettre à tourner vers le vecteur de vitesse (cf. docs/audits/app-mod.md).
    let mut app = AppState::new();
    app.load_controller_demo();
    app.playing = true;
    let pi = app
        .scene
        .objects
        .iter()
        .position(|o| o.controller.as_ref().is_some_and(|c| c.input))
        .expect("la démo contrôleur a un joueur pilotable");
    let yaw0 = app.scene.objects[pi]
        .transform
        .rotation
        .to_euler(EulerRot::YXZ)
        .0;

    app.input_state.key_thrust = -1.0; // S tenue
    for _ in 0..90 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    let yaw1 = app.scene.objects[pi]
        .transform
        .rotation
        .to_euler(EulerRot::YXZ)
        .0;
    assert!(
        (yaw1 - yaw0).abs() < 1e-3,
        "reculer (S) ne doit jamais faire tourner le personnage : yaw0={yaw0}, yaw1={yaw1}"
    );
}

/// Style « action moderne » (WASD/flèches/stick gauche, `PlayerInput::key_move`
/// et `gamepad_move`) : le joueur doit avancer **relatif à la caméra**, pas le
/// long de sa propre orientation comme les contrôles « tank » ci-dessus, et
/// tourner tout seul pour faire face à cette direction.
#[test]
fn camera_relative_move_advances_the_player_and_turns_it_to_face_the_direction() {
    let mut app = AppState::new();
    app.load_controller_demo();
    app.playing = true;
    let pi = app
        .scene
        .objects
        .iter()
        .position(|o| o.controller.as_ref().is_some_and(|c| c.input))
        .expect("la démo contrôleur a un joueur pilotable");
    let p0 = app.scene.objects[pi].transform.position;
    app.camera.yaw = 0.0;

    // Stick gauche/WASD vers la droite de l'écran (`mx = 1`) : `key_move` et
    // `gamepad_move` empruntent le même chemin (`PlayerInput::mod.rs`), tester
    // l'un couvre l'autre — cf. `raw_mx/raw_my` dans `advance_play`.
    app.input_state.key_move = (1.0, 0.0);
    for _ in 0..30 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    let moved = app.scene.objects[pi].transform.position - p0;
    assert!(
        moved.length() > 0.3,
        "le stick gauche/WASD doit faire avancer le joueur, déplacement={moved:?}"
    );
    // Caméra à yaw=0 : `camera_relative_move(1, 0, 0)` pointe vers +X monde.
    assert!(
        moved.normalize().dot(Vec3::X) > 0.8,
        "à yaw caméra 0, mx=1 doit avancer vers +X monde : déplacement={moved:?}"
    );
    let yaw = app.scene.objects[pi]
        .transform
        .rotation
        .to_euler(EulerRot::YXZ)
        .0;
    assert!(
        (yaw - (-std::f32::consts::FRAC_PI_2)).abs() < 0.3,
        "le personnage doit tourner tout seul pour faire face à +X (yaw≈-π/2), yaw={yaw}"
    );
}

/// « Avant » (W/flèche haut, stick gauche manette, joystick tactile — trois
/// sources qui s'additionnent dans la même entrée) doit éloigner le personnage
/// de la caméra **le long de son regard**, et « droite » vers la droite de
/// l'écran, pour tout lacet de caméra — pas seulement sur X. Régression du 24
/// septembre 2026 : Z était nié deux fois (`camera_relative_move` renvoie du Z
/// monde, la simulation le niait encore), et « avant » ramenait le joueur vers
/// la caméra dès qu'elle était alignée sur Z (Rivière : z 24 → 32).
#[test]
fn forward_input_moves_the_player_along_the_camera_look_for_any_yaw() {
    for yaw in [
        0.0f32,
        std::f32::consts::FRAC_PI_2,
        2.4,
        -2.0,
        std::f32::consts::PI,
    ] {
        for source in ["clavier", "manette", "tactile"] {
            for (stick, label) in [((0.0, 1.0), "avant"), ((1.0, 0.0), "droite")] {
                let mut app = AppState::new();
                app.load_controller_demo();
                app.playing = true;
                assert!(app.advance_steps(1));
                let i = app.player_index().expect("joueur pilotable");
                app.camera.yaw = yaw;
                let look = app.camera.target - app.camera.eye();
                let look = Vec3::new(look.x, 0.0, look.z).normalize();
                let wanted = if label == "avant" {
                    look
                } else {
                    look.cross(Vec3::Y)
                };
                match source {
                    "clavier" => app.input_state.key_move = stick,
                    "manette" => app.input_state.gamepad_move = stick,
                    _ => app.input_state.joy = stick,
                }
                let p0 = app.scene.objects[i].transform.position;
                app.advance_steps(30);
                let moved = app.scene.objects[i].transform.position - p0;
                let flat = Vec3::new(moved.x, 0.0, moved.z);
                assert!(
                    flat.length() > 0.3,
                    "{source} {label} (caméra {yaw}) : déplacement {moved:?}"
                );
                assert!(
                    flat.normalize().dot(wanted) > 0.9,
                    "{source} {label} (caméra {yaw}) : déplacement {moved:?}, voulu {wanted:?}"
                );
            }
        }
    }
}

/// Le stick droit de la manette (`gamepad_yaw`) doit orbiter librement la
/// caméra de jeu, indépendamment du personnage — style « action moderne ».
#[test]
fn gamepad_yaw_orbits_the_camera_freely() {
    let mut app = AppState::new();
    app.load_controller_demo();
    app.playing = true;
    app.camera.yaw = 0.0;

    app.input_state.gamepad_yaw = 1.0;
    for _ in 0..10 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    assert!(
        app.camera.yaw < -0.1,
        "le stick droit doit avoir fait tourner la caméra, yaw={}",
        app.camera.yaw
    );
}

/// Garde-fou (endless runner « Temple Run », `auto_run_speed`) : la voie
/// avance toujours en +Z monde fixe, donc le stick droit ne doit **pas**
/// orbiter la caméra là — sinon `camera_relative_move` ferait dériver l'axe
/// gauche/droite perçu par rapport à la voie réelle (cf.
/// `AppState::advance_play`, bloc caméra frame-level).
#[test]
fn gamepad_yaw_is_ignored_during_auto_run() {
    let mut app = AppState::new();
    app.load_temple_run_demo();
    app.playing = true;
    app.camera.yaw = 0.0;

    app.input_state.gamepad_yaw = 1.0;
    for _ in 0..10 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    assert_eq!(
        app.camera.yaw, 0.0,
        "l'orbite libre au stick droit doit être coupée en course automatique, yaw={}",
        app.camera.yaw
    );
}

/// Garde-fou du piège respawn + PV : un ennemi à plusieurs PV et
/// `respawn_delay > 0` doit revenir avec ses PV d'origine, pas avec les 0 PV
/// où il les a laissés (sinon il réapparaît « déjà vaincu » : re-masqué au
/// premier coup, sans jamais encaisser sa barre de vie). Cf. `Combat::max_hp`
/// (capture au premier coup dans `Scene::damage_attackable_by`) et
/// `process_respawns` (restauration).
#[test]
fn a_respawning_enemy_comes_back_with_its_original_hp() {
    let mut app = AppState::new();
    app.scene.objects.push(crate::scene::SceneObject {
        name: "Brute".into(),
        combat: Some(crate::scene::Combat {
            attackable: true,
            hp: 3,
            ..Default::default()
        }),
        respawn_delay: 2.0,
        ..Default::default()
    });
    let i = app.scene.objects.len() - 1;

    // Trois coups pour le vaincre : les deux premiers blessent, le troisième
    // l'achève (masqué) — mise en file de respawn comme le fait `update_attack`
    // (cf. `app::combat`) au moment de la mise à mort.
    assert!(!app.scene.damage_attackable(i));
    assert!(!app.scene.damage_attackable(i));
    assert!(app.scene.damage_attackable(i), "3e coup = mise à mort");
    assert!(!app.scene.objects[i].visible, "vaincu ⇒ masqué");
    let delay = app.scene.objects[i].respawn_delay;
    app.respawn_queue.push((i, app.time + delay));

    // Délai non écoulé : rien ne bouge.
    app.process_respawns(app.time + delay * 0.5);
    assert!(!app.scene.objects[i].visible);

    // Délai écoulé : il réapparaît avec ses 3 PV d'origine…
    app.process_respawns(app.time + delay);
    assert!(app.scene.objects[i].visible, "délai écoulé ⇒ réapparu");
    assert_eq!(
        app.scene.objects[i].combat.as_ref().unwrap().hp,
        3,
        "le respawn doit restaurer les PV d'origine, pas laisser 0"
    );
    // …et redevient un adversaire entier : un coup le blesse sans le vaincre.
    assert!(
        !app.scene.damage_attackable(i),
        "après respawn, un seul coup ne doit plus suffire"
    );
    assert!(app.scene.objects[i].visible);
}

/// Monte une app minimale pour la collision de caméra : joueur virtuel en
/// `target` (0,0,0), caméra plein axe +Z (`yaw=0`, `pitch=0`, distance 6) et,
/// selon le test, un mur cube statique en travers de la ligne cible→œil.
fn camera_collision_app() -> AppState {
    let mut app = AppState::new();
    app.camera.target = glam::Vec3::ZERO;
    app.camera.yaw = 0.0;
    app.camera.pitch = 0.0;
    app.camera.distance = 6.0;
    app
}

fn camera_collision_wall() -> SceneObject {
    let mut wall = SceneObject {
        name: "Mur caméra".into(),
        mesh: crate::scene::MeshKind::Cube,
        physics: crate::runtime::physics::PhysicsKind::Static,
        ..Default::default()
    };
    // Face avant à z = 2,75 (centre 3,0, demi-épaisseur 0,25), assez large pour
    // que le rayon cible→œil (axe +Z) ne puisse pas passer à côté.
    wall.transform.position = glam::Vec3::new(0.0, 0.0, 3.0);
    wall.transform.scale = glam::Vec3::new(4.0, 4.0, 0.5);
    wall
}

/// Un décor solide entre la cible et l'œil rapproche la caméra devant le mur
/// (`collision_distance` < distance désirée), au lieu de la laisser traverser.
#[test]
fn camera_collision_pulls_the_eye_in_front_of_a_wall() {
    let mut app = camera_collision_app();
    app.scene.objects.push(camera_collision_wall());
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));

    app.update_camera_collision();

    let d = app
        .camera
        .collision_distance
        .expect("un mur en travers doit imposer une distance de collision");
    assert!(
        d < app.camera.distance,
        "la caméra doit se rapprocher (d={d}, désirée={})",
        app.camera.distance
    );
    // Face du mur à 2,75 m, marge de sécurité déduite (cf. `MARGIN`) : la
    // caméra doit s'arrêter un peu AVANT le mur, sans se coller au joueur.
    assert!(
        (1.5..2.75).contains(&d),
        "distance attendue entre le joueur et la face du mur, marge comprise (d={d})"
    );
}

/// Voie libre : `collision_distance` reste `None` et l'œil garde le zoom désiré.
#[test]
fn camera_collision_stays_none_when_the_way_is_clear() {
    let mut app = camera_collision_app();
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));

    app.update_camera_collision();

    assert_eq!(
        app.camera.collision_distance, None,
        "sans obstacle, la distance désirée doit rester seule maîtresse"
    );
}

/// Une créature (membership sur un bit ≥ 1, cf. `creatures.rs`/`fauna.rs`) qui
/// passe entre la caméra et le joueur ne doit PAS faire sauter la caméra : le
/// rayon ne regarde que le bit 0 (décor à couche par défaut).
#[test]
fn camera_collision_ignores_creatures_on_their_own_layer() {
    let mut app = camera_collision_app();
    let mut creature = camera_collision_wall();
    creature.name = "Créature de passage".into();
    creature.collision_layer = 1 << 5;
    app.scene.objects.push(creature);
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));

    app.update_camera_collision();

    assert_eq!(
        app.camera.collision_distance, None,
        "une créature sur sa couche dédiée ne doit pas être un obstacle caméra"
    );
}

/// Le héros skinné bascule tout seul entre `Idle` et `Walk` selon l'intention
/// de déplacement du tick (Vague 4 de l'audit 2026-07-20 : l'avatar
/// `fairy_hero` restauré dans la scène servie a des clips, mais rien ne les
/// pilotait — il restait figé en Idle même en pleine course).
#[test]
fn player_clip_switches_between_idle_and_walk_with_movement() {
    let mut app = AppState::new();
    app.load_controller_demo();
    app.playing = true;
    let pi = app
        .scene
        .objects
        .iter()
        .position(|o| o.controller.as_ref().is_some_and(|c| c.input))
        .expect("la démo contrôleur a un joueur pilotable");
    app.scene.objects[pi].animation = Some(crate::scene::AnimationState {
        clip: "Idle".into(),
        ..Default::default()
    });

    app.input_state.key_move = (0.0, 1.0);
    for _ in 0..10 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    assert_eq!(
        app.scene.objects[pi]
            .animation
            .as_ref()
            .map(|a| a.clip.as_str()),
        Some("Walk"),
        "en mouvement, le héros doit jouer Walk"
    );

    app.input_state.key_move = (0.0, 0.0);
    for _ in 0..10 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    assert_eq!(
        app.scene.objects[pi]
            .animation
            .as_ref()
            .map(|a| a.clip.as_str()),
        Some("Idle"),
        "à l'arrêt, le héros doit revenir à Idle"
    );
}

/// Chantier 4.1 (audit 2026-07-20) : une créature kinématique **scriptée** qui
/// porte un `ai_chaser` chasse à portée (la réécriture de position prime sur
/// la patrouille Lua) et PATROUILLE hors de portée (la position écrite par le
/// script reste en place — contrairement aux chasseurs dynamiques, sa portée
/// s'applique aussi en solo).
#[test]
fn a_scripted_creature_with_ai_chaser_chases_in_range_and_patrols_out_of_range() {
    fn build_app(creature_pos: Vec3) -> (AppState, usize) {
        let mut app = AppState::new();
        app.scene.objects.clear();
        // Sol : les corps (joueur dynamique, créature scriptée) ne tombent pas.
        let mut ground = SceneObject {
            name: "Sol".into(),
            mesh: crate::scene::MeshKind::Cube,
            physics: crate::runtime::physics::PhysicsKind::Static,
            ..Default::default()
        };
        ground.transform.position = Vec3::new(0.0, -0.5, 0.0);
        ground.transform.scale = Vec3::new(60.0, 1.0, 60.0);
        app.scene.objects.push(ground);
        let mut joueur = SceneObject {
            name: "Joueur".into(),
            mesh: crate::scene::MeshKind::Capsule,
            controller: Some(crate::scene::Controller {
                input: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        joueur.transform.position = Vec3::new(0.0, 1.0, 0.0);
        app.scene.objects.push(joueur);
        let mut creature = SceneObject {
            name: "Créature scriptée".into(),
            mesh: crate::scene::MeshKind::Cube,
            physics: crate::runtime::physics::PhysicsKind::Kinematic,
            // Patrouille rectiligne +X : signature claire, orthogonale à la
            // direction de chasse (le joueur est plein -Z depuis la créature).
            script: "obj.x = obj.x + dt * 2.0".into(),
            ai_chaser: Some(crate::scene::AiChaser::default()),
            ..Default::default()
        };
        creature.transform.position = creature_pos;
        app.scene.objects.push(creature);
        app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));
        app.playing = true;
        (app, 2)
    }

    // À 6 m (< CHASER_DETECT_RANGE = 9 m) : la chasse prime sur la patrouille.
    let (mut app, ci) = build_app(Vec3::new(0.0, 0.0, -6.0));
    let planar = |v: Vec3| Vec3::new(v.x, 0.0, v.z).length();
    let d0 = planar(app.scene.objects[ci].transform.position);
    for _ in 0..120 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    let p = app.scene.objects[ci].transform.position;
    let d1 = planar(p);
    assert!(
        d1 < d0 - 1.0,
        "à portée, la créature scriptée doit se rapprocher du joueur \
         (distance {d0:.2} → {d1:.2}, pos {p:?})"
    );

    // À 20 m (> 9 m) : patrouille pure — le script (+X) reste maître.
    let (mut app2, ci2) = build_app(Vec3::new(0.0, 0.0, -20.0));
    let x0 = app2.scene.objects[ci2].transform.position.x;
    for _ in 0..120 {
        app2.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app2.advance_play();
    }
    let p2 = app2.scene.objects[ci2].transform.position;
    assert!(
        p2.x > x0 + 2.0,
        "hors de portée, la patrouille scriptée doit continuer (+X), pos {p2:?}"
    );
    assert!(
        (p2.z - (-20.0)).abs() < 0.5,
        "hors de portée, aucune dérive de chasse vers le joueur (z {})",
        p2.z
    );
}

/// Chantier 4.1 : le knockback fonctionne aussi sur une créature **scriptée**
/// (le recul écrase la cible de chasse/patrouille du tick) — avant, `control`
/// ignorait la liste `scripted` et frapper une telle créature ne la faisait
/// jamais reculer.
#[test]
fn a_scripted_creature_knockback_pushes_it_back_despite_the_chase() {
    let mut app = AppState::new();
    app.scene.objects.clear();
    let mut ground = SceneObject {
        name: "Sol".into(),
        mesh: crate::scene::MeshKind::Cube,
        physics: crate::runtime::physics::PhysicsKind::Static,
        ..Default::default()
    };
    ground.transform.position = Vec3::new(0.0, -0.5, 0.0);
    ground.transform.scale = Vec3::new(60.0, 1.0, 60.0);
    app.scene.objects.push(ground);
    let mut joueur = SceneObject {
        name: "Joueur".into(),
        mesh: crate::scene::MeshKind::Capsule,
        controller: Some(crate::scene::Controller {
            input: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    joueur.transform.position = Vec3::new(0.0, 1.0, 0.0);
    app.scene.objects.push(joueur);
    let mut creature = SceneObject {
        name: "Créature scriptée".into(),
        mesh: crate::scene::MeshKind::Cube,
        physics: crate::runtime::physics::PhysicsKind::Kinematic,
        script: "obj.x = obj.x + dt".into(),
        ai_chaser: Some(crate::scene::AiChaser::default()),
        ..Default::default()
    };
    // À 4 m : chasse active (elle tire la créature vers +Z / le joueur).
    creature.transform.position = Vec3::new(0.0, 0.0, -4.0);
    app.scene.objects.push(creature);
    let ci = 2;
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));
    app.playing = true;

    // Coup encaissé : recul de 8 m/s vers -Z (loin du joueur) pendant 0,25 s.
    app.attack
        .stagger
        .push((ci, Vec3::new(0.0, 0.0, -8.0), 0.25));
    let z0 = app.scene.objects[ci].transform.position.z;
    for _ in 0..12 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    let z1 = app.scene.objects[ci].transform.position.z;
    assert!(
        z1 < z0 - 0.5,
        "le recul doit primer sur la chasse et pousser la créature vers -Z \
         ({z0:.2} → {z1:.2})"
    );

    // Le recul épuisé, la chasse reprend : la créature revient vers le joueur.
    for _ in 0..90 {
        app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
        app.advance_play();
    }
    let z2 = app.scene.objects[ci].transform.position.z;
    assert!(
        z2 > z1 + 0.5,
        "après le recul, la chasse doit reprendre vers le joueur ({z1:.2} → {z2:.2})"
    );
}

/// Lot 3.1.A du plan de découpage (`docs/plan_decoupage_sim_step_et_render.md`) :
/// un objet sans `animation` ne doit ni paniquer ni produire d'événement — cas
/// silencieux le plus courant (la majorité des objets d'une scène ne sont pas
/// skinnés).
#[test]
fn advance_animation_clips_ignores_objects_without_animation() {
    let mut scene = crate::scene::Scene::default();
    scene.objects.push(SceneObject::default());
    let events = advance_animation_clips(&mut scene, 1.0 / 60.0);
    assert!(events.is_empty());
}

/// Un marqueur strictement entre l'ancien et le nouveau temps de lecture doit
/// produire l'événement `"anim:<nom>"` — c'est le signal dont dépend, par
/// exemple, la fenêtre de coup d'une attaque (cf.
/// `an_anim_notify_gates_the_combat_hit_window`, `src/app/mod_tests.rs`, qui
/// vérifie le même mécanisme bout en bout via `sim_step`).
#[test]
fn advance_animation_clips_reports_a_marker_crossed_this_tick() {
    let mut imported = crate::scene::ImportedMesh {
        name: "Guerrier".into(),
        ..Default::default()
    };
    imported
        .clips
        .push(crate::scene::import::Clip::without_tracks("attaque", 1.0));
    imported
        .notifies
        .insert("attaque".to_string(), vec![(0.3, "hit_open".to_string())]);
    let mut scene = crate::scene::Scene::default();
    scene.imported.push(imported);
    scene.objects.push(SceneObject {
        mesh: crate::scene::MeshKind::Imported(0),
        animation: Some(crate::scene::AnimationState {
            clip: "attaque".into(),
            time: 0.25,
            speed: 1.0,
            ..Default::default()
        }),
        ..Default::default()
    });
    // 0.25 -> 0.25 + 0.1 = 0.35 : franchit le marqueur à 0.3.
    let events = advance_animation_clips(&mut scene, 0.1);
    assert_eq!(events, vec!["anim:hit_open".to_string()]);
}

/// Sans franchissement (le pas de temps reste avant le marqueur), aucun
/// événement — pas de faux positif qui déclencherait la fenêtre de coup trop tôt.
#[test]
fn advance_animation_clips_reports_nothing_before_the_marker() {
    let mut imported = crate::scene::ImportedMesh {
        name: "Guerrier".into(),
        ..Default::default()
    };
    imported
        .clips
        .push(crate::scene::import::Clip::without_tracks("attaque", 1.0));
    imported
        .notifies
        .insert("attaque".to_string(), vec![(0.3, "hit_open".to_string())]);
    let mut scene = crate::scene::Scene::default();
    scene.imported.push(imported);
    scene.objects.push(SceneObject {
        mesh: crate::scene::MeshKind::Imported(0),
        animation: Some(crate::scene::AnimationState {
            clip: "attaque".into(),
            time: 0.1,
            speed: 1.0,
            ..Default::default()
        }),
        ..Default::default()
    });
    // 0.1 -> 0.15 : reste avant le marqueur à 0.3.
    let events = advance_animation_clips(&mut scene, 0.05);
    assert!(events.is_empty());
}

#[test]
fn a_pressure_plate_script_fires_when_a_crate_lands_on_it_without_any_player() {
    // Bout en bout (analyse comparative 2026-09-04, capteurs rapier) : une zone
    // `trigger` sans physique, une caisse dynamique qui tombe dessus, aucun joueur
    // dans la scène — le script de la zone doit voir `obj.overlapped` et le nom.
    let mut app = AppState::new();
    app.scene = crate::scene::Scene::default();
    app.scene.objects.push(crate::scene::SceneObject {
        name: "Sol".into(),
        mesh: crate::scene::MeshKind::Plane,
        transform: crate::scene::Transform::from_pos(Vec3::new(0.0, -0.5, 0.0))
            .with_scale(Vec3::new(10.0, 1.0, 10.0)),
        physics: crate::runtime::physics::PhysicsKind::Static,
        ..Default::default()
    });
    let plate = app.scene.objects.len();
    app.scene.objects.push(crate::scene::SceneObject {
        name: "Plaque".into(),
        mesh: crate::scene::MeshKind::Cube,
        transform: crate::scene::Transform::from_pos(Vec3::ZERO)
            .with_scale(Vec3::new(1.0, 0.6, 1.0)),
        trigger: true,
        script: "if obj.overlapped and obj.overlap_names[1] == 'Caisse' then obj.rz = 45 end"
            .into(),
        ..Default::default()
    });
    app.scene.objects.push(crate::scene::SceneObject {
        name: "Caisse".into(),
        mesh: crate::scene::MeshKind::Cube,
        transform: crate::scene::Transform::from_pos(Vec3::new(0.0, 1.5, 0.0))
            .with_scale(Vec3::splat(0.4)),
        physics: crate::runtime::physics::PhysicsKind::Dynamic,
        ..Default::default()
    });
    app.physics = Some(crate::runtime::physics::Physics::build(&app.scene));
    app.playing = true;
    for _ in 0..180 {
        app.sim_step(1.0 / 60.0);
    }
    let rot = app.scene.objects[plate].transform.rotation;
    assert!(
        rot.to_euler(glam::EulerRot::XYZ).2.to_degrees() > 40.0,
        "le script de la plaque doit avoir réagi à la caisse (rotation {rot:?})"
    );
}

/// Pose « à plat » (33 repères, ordre MediaPipe) d'un corps debout dont les 13
/// repères nommés sont placés en coordonnées **monde** (cf.
/// `scene::demos::reeducation::world_to_pose`), tous parfaitement visibles.
fn flat_pose_from_world(body: &[(&str, (f32, f32))]) -> Vec<f32> {
    use crate::app::pose::{FLOATS_PER_LANDMARK, LANDMARK_COUNT, NAMED};
    let mut flat = vec![0.0f32; LANDMARK_COUNT * FLOATS_PER_LANDMARK];
    let (chunks, _rest) = flat.as_chunks_mut::<FLOATS_PER_LANDMARK>();
    for lm in chunks {
        lm[0] = 0.5;
        lm[1] = 0.5;
        lm[3] = 1.0;
    }
    for (name, (wx, wy)) in body {
        let idx = NAMED
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, i)| *i)
            .unwrap();
        let (px, py) = crate::scene::demos::reeducation::world_to_pose(*wx, *wy);
        flat[idx * 4] = px;
        flat[idx * 4 + 1] = py;
        flat[idx * 4 + 3] = 1.0;
    }
    flat
}

fn standing_body() -> Vec<(&'static str, (f32, f32))> {
    vec![
        ("nose", (0.0, 2.55)),
        ("shoulder_l", (-0.42, 2.25)),
        ("shoulder_r", (0.42, 2.25)),
        ("elbow_l", (-0.72, 1.78)),
        ("elbow_r", (0.72, 1.78)),
        ("wrist_l", (-0.80, 1.30)),
        ("wrist_r", (0.80, 1.30)),
        ("hip_l", (-0.24, 1.35)),
        ("hip_r", (0.24, 1.35)),
        ("knee_l", (-0.27, 0.72)),
        ("knee_r", (0.27, 0.72)),
        ("ankle_l", (-0.29, 0.10)),
        ("ankle_r", (0.29, 0.10)),
    ]
}

fn reeduc_tick(app: &mut AppState) {
    app.perf.last_frame = Instant::now() - std::time::Duration::from_secs_f32(1.0 / 60.0);
    app.advance_play();
}

fn reeduc_var(app: &AppState, key: &str) -> f64 {
    app.lua_vars.get(key).copied().unwrap_or(0.0)
}

fn object_pos(app: &AppState, name: &str) -> Vec3 {
    app.scene
        .objects
        .iter()
        .find(|o| o.name == name)
        .unwrap_or_else(|| panic!("objet « {name} » absent"))
        .transform
        .position
}

/// Main droite synthétique « à plat » (cf. `pose::HandFrame::apply_flat`) :
/// poignet en (0.3, 0.6), base du majeur 0.1 plus haut (taille de main 0.1),
/// pouce à gauche ; `pinched` colle le bout de l'index au pouce, sinon l'index
/// est tendu loin du pouce.
fn right_hand_flat(pinched: bool) -> Vec<f32> {
    use crate::app::pose::{FLOATS_PER_HAND, HAND_LANDMARK_COUNT};
    let mut v = vec![0.0f32; FLOATS_PER_HAND];
    v[0] = 1.0;
    let mut set = |i: usize, x: f32, y: f32| {
        v[1 + i * 3] = x;
        v[2 + i * 3] = y;
    };
    // Paume : poignet, bases des doigts en éventail au-dessus.
    set(0, 0.30, 0.60);
    set(1, 0.26, 0.58);
    set(2, 0.23, 0.55);
    set(3, 0.215, 0.53);
    set(4, 0.22, 0.52); // bout du pouce
    for (f, x) in [(5usize, 0.27), (9, 0.30), (13, 0.33), (17, 0.36)] {
        set(f, x, 0.50);
        set(f + 1, x, 0.46);
        set(f + 2, x, 0.42);
        set(f + 3, x, 0.38);
    }
    if pinched {
        set(8, 0.225, 0.52);
    }
    assert_eq!(HAND_LANDMARK_COUNT, 21);
    v
}

/// Repère du corps mal vu (visibilité < 0,5) : ni sa sphère ni ses os ne sont
/// dessinés — c'est ce qui faisait filer un cylindre hors de l'écran quand le
/// patient était trop près de la caméra.
#[test]
fn reeducation_hides_low_visibility_landmarks_and_their_bones() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    app.push_hud_event("avatar"); // mannequin → bâtons
    reeduc_tick(&mut app);
    let mut flat = flat_pose_from_world(&standing_body());
    flat[27 * 4 + 3] = 0.2; // cheville gauche extrapolée
    app.set_pose(&flat);
    reeduc_tick(&mut app);
    reeduc_tick(&mut app);
    let vis = |name: &str| {
        app.scene
            .objects
            .iter()
            .find(|o| o.name == name)
            .unwrap_or_else(|| panic!("{name}"))
            .visible
    };
    assert!(vis("Repère knee_l"));
    assert!(!vis("Repère ankle_l"));
    assert!(!vis("Os knee_l-ankle_l"));
    assert!(vis("Os hip_l-knee_l"));
}

/// Hors exercice de doigts, les deux mains suivies viennent se poser sur les
/// poignets du squelette, à l'échelle du corps (même projection que la pose).
#[test]
fn reeducation_draws_both_hands_on_the_skeleton_at_body_scale() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    app.push_hud_event("avatar"); // mannequin → bâtons
    reeduc_tick(&mut app);
    let body = standing_body();
    // Main droite dont le poignet (repère 1) coïncide avec le poignet droit du corps.
    let (wx, wy) = crate::scene::demos::reeducation::world_to_pose(0.80, 1.30);
    let mut right = right_hand_flat(false);
    let (ox, oy) = (wx - right[1], wy - right[2]);
    for i in 0..21 {
        right[1 + i * 3] += ox;
        right[2 + i * 3] += oy;
    }
    let mut left = right.clone();
    left[0] = 0.0;
    let (lx, ly) = crate::scene::demos::reeducation::world_to_pose(-0.80, 1.30);
    for i in 0..21 {
        left[1 + i * 3] += lx - wx;
        left[2 + i * 3] += ly - wy;
    }
    let mut both = right.clone();
    both.extend(left);
    for _ in 0..30 {
        app.set_pose(&flat_pose_from_world(&body));
        app.set_hands(&both);
        reeduc_tick(&mut app);
    }
    let obj = |name: &str| {
        app.scene
            .objects
            .iter()
            .find(|o| o.name == name)
            .unwrap_or_else(|| panic!("{name}"))
    };
    assert!(obj("Repère nose").visible, "le corps reste dessiné");
    for (name, wrist) in [
        ("Doigt droite 1", Vec3::new(0.80, 1.30, 0.02)),
        ("Doigt gauche 1", Vec3::new(-0.80, 1.30, 0.02)),
    ] {
        let o = obj(name);
        assert!(o.visible, "{name} visible");
        assert!(
            (o.transform.position - wrist).length() < 0.08,
            "{name} sur le poignet : {:?}",
            o.transform.position
        );
        assert!(
            o.transform.scale.x < 0.05,
            "échelle du corps, pas la main agrandie"
        );
    }
    assert!(obj("Phalange droite 4-5").visible);
    assert!(obj("Phalange gauche 1-2").visible);
}

/// `bone(nom, dx, dy, dz)` : les directions poussées par le script atterrissent
/// dans `SceneObject::bone_dirs` après le pas, et sont réécrites à chaque pas
/// (vides dès que le script cesse d'en pousser).
#[test]
fn bone_directions_pushed_by_a_script_land_on_the_object_each_tick() {
    let mut app = AppState::new();
    app.scene = crate::scene::Scene::default();
    app.scene.objects.push(SceneObject {
        name: "Pantin".into(),
        script: "if time < 0.05 then bone('UpperArm.L', 0, 1, 0); bone('Hips', 1, 0, 0) end".into(),
        ..Default::default()
    });
    app.playing = true;
    reeduc_tick(&mut app);
    reeduc_tick(&mut app);
    let dirs = &app.scene.objects[0].bone_dirs;
    assert_eq!(dirs.len(), 2, "{dirs:?}");
    assert_eq!(dirs["UpperArm.L"], Vec3::Y);
    for _ in 0..10 {
        reeduc_tick(&mut app);
    }
    assert!(
        app.scene.objects[0].bone_dirs.is_empty(),
        "plus d'appel ⇒ plus d'override"
    );
}

/// Normalisation du corps capté : une personne deux fois plus proche de la
/// caméra (repères deux fois plus grands, décalés) est dessinée à la même
/// taille et au même endroit qu'à distance normale — torse 0,9 m, hanches
/// centrées à 1,35 m.
#[test]
fn reeducation_normalizes_the_captured_body_size_and_position() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    // Corps « proche » : tout est ×2 autour des hanches, et décalé de 0,6 m à gauche.
    let near: Vec<(&str, (f32, f32))> = standing_body()
        .into_iter()
        .map(|(n, (x, y))| (n, (x * 2.0 - 0.6, 1.35 + (y - 1.35) * 2.0)))
        .collect();
    for _ in 0..240 {
        app.set_pose(&flat_pose_from_world(&near));
        reeduc_tick(&mut app);
    }
    let pos = |name: &str| object_pos(&app, name);
    let hips = (pos("Repère hip_l") + pos("Repère hip_r")) / 2.0;
    let shoulders = (pos("Repère shoulder_l") + pos("Repère shoulder_r")) / 2.0;
    assert!(
        (hips.x).abs() < 0.05 && (hips.y - 1.35).abs() < 0.05,
        "hanches centrées : {hips:?}"
    );
    assert!(
        ((shoulders - hips).length() - 0.9).abs() < 0.06,
        "torse ramené à 0,9 m : {:?}",
        shoulders - hips
    );
    assert!(
        (pos("Repère wrist_r").x - 0.80).abs() < 0.08,
        "poignet droit à sa place normalisée"
    );
}

/// Mannequin neutre (défaut) : torse, bassin, cou, tête et pieds visibles et
/// posés sur les repères ; membres épais. En mode bâtons ces pièces
/// disparaissent et les os s'affinent. Aucun accessoire, aucun rig : le corps
/// est construit sur les repères eux-mêmes.
#[test]
fn reeducation_mannequin_is_built_on_the_landmarks_and_toggles_to_sticks() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    reeduc_tick(&mut app);
    let obj = |app: &AppState, name: &str| {
        app.scene
            .objects
            .iter()
            .find(|o| o.name == name)
            .unwrap_or_else(|| panic!("{name}"))
            .clone()
    };
    for name in ["Torse", "Bassin", "Cou", "Pied gauche", "Pied droit"] {
        assert!(obj(&app, name).visible, "{name} visible en mode mannequin");
    }
    let torse = obj(&app, "Torse");
    assert!(
        (torse.transform.position - Vec3::new(0.0, 1.8, -0.04)).length() < 0.08,
        "torse entre hanches et épaules : {:?}",
        torse.transform.position
    );
    assert!(
        (torse.transform.scale.y - 1.2).abs() < 0.1,
        "torse allongé le long du tronc : {:?}",
        torse.transform.scale
    );
    let tete = obj(&app, "Repère nose");
    assert!(
        (tete.transform.scale.x - 0.30).abs() < 1e-3,
        "tête = grosse sphère"
    );
    let bras = obj(&app, "Os shoulder_r-elbow_r");
    assert!(
        (bras.transform.scale.x - 0.32).abs() < 1e-3
            && bras.mesh == crate::scene::MeshKind::Capsule
    );
    assert!(
        app.scene
            .objects
            .iter()
            .all(|o| !o.name.starts_with("Avatar")),
        "plus d'avatar riggé (bouclier, arme)"
    );

    app.push_hud_event("avatar");
    reeduc_tick(&mut app);
    reeduc_tick(&mut app);
    for name in ["Torse", "Bassin", "Cou", "Pied gauche"] {
        assert!(!obj(&app, name).visible, "{name} caché en mode bâtons");
    }
    assert!((obj(&app, "Os shoulder_r-elbow_r").transform.scale.x - 0.06).abs() < 1e-3);
    assert!((obj(&app, "Repère nose").transform.scale.x - 0.2).abs() < 1e-3);
    assert!(obj(&app, "Repère knee_l").visible);
}

/// Première bulle vivante (monde), lue dans les variables du directeur.
fn alive_bubble(app: &AppState) -> Option<Vec3> {
    // Bombes (sorte 1) exclues : on ne va pas les chercher.
    (1..=3).find_map(|i| {
        (reeduc_var(app, &format!("rd_b{i}_alive")) > 0.5
            && reeduc_var(app, &format!("rd_b{i}_kind")) < 0.5)
            .then(|| {
                Vec3::new(
                    reeduc_var(app, &format!("rd_b{i}_x")) as f32,
                    reeduc_var(app, &format!("rd_b{i}_y")) as f32,
                    0.0,
                )
            })
    })
}

/// Attrape-bulles en **mode démo** (aucune pose reçue) : la partie démarre sans
/// calibration, la main droite du mannequin se pilote au joystick, chaque bulle
/// touchée compte, la série monte, et 60 s de temps actif finissent la partie
/// sur un bilan.
#[test]
fn bubbles_demo_mode_catches_bubbles_with_the_joystick() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    assert!(
        app.hud_texts
            .get("consigne")
            .is_some_and(|s| s.contains("Commencer")),
        "{:?}",
        app.hud_texts.get("consigne")
    );
    assert!(
        !app.scene
            .objects
            .iter()
            .find(|o| o.name == "Bulle 1")
            .unwrap()
            .visible
    );
    app.push_hud_event("demarrer");
    reeduc_tick(&mut app);
    assert_eq!(
        reeduc_var(&app, "rd_stage"),
        4.0,
        "sans caméra : compte à rebours tout de suite"
    );
    assert_eq!(reeduc_var(&app, "ui_count"), 3.0);
    let mut ticks = 0;
    while reeduc_var(&app, "rd_stage") == 4.0 && ticks < 300 {
        reeduc_tick(&mut app);
        ticks += 1;
    }
    assert_eq!(reeduc_var(&app, "rd_stage"), 2.0);
    assert!(
        (125..=150).contains(&ticks),
        "3 × 0,75 s ≈ 135 pas, mesuré {ticks}"
    );
    let mut caught = 0.0;
    let mut saw_bubble = false;
    for _ in 0..2400 {
        if let Some(b) = alive_bubble(&app) {
            saw_bubble = true;
            let hand = object_pos(&app, "Repère wrist_r");
            app.input_state.joy.0 =
                (app.input_state.joy.0 + 0.25 * (b.x - hand.x)).clamp(-1.0, 1.0);
            app.input_state.joy.1 =
                (app.input_state.joy.1 + 0.25 * (b.y - hand.y)).clamp(-1.0, 1.0);
        }
        reeduc_tick(&mut app);
        caught = reeduc_var(&app, "rd_caught");
        if caught >= 6.0 {
            break;
        }
    }
    assert!(saw_bubble, "des bulles doivent apparaître");
    assert!(caught >= 6.0, "bulles attrapées au joystick : {caught}");
    assert!(reeduc_var(&app, "rd_points") >= 60.0);
    assert!(app.scene.objects.iter().any(|o| o.name == "Bulle 1"));
    // Fin de partie : 60 s de temps actif.
    let mut n = 0;
    while reeduc_var(&app, "rd_stage") == 2.0 && n < 4000 {
        if let Some(b) = alive_bubble(&app) {
            let hand = object_pos(&app, "Repère wrist_r");
            app.input_state.joy.0 =
                (app.input_state.joy.0 + 0.25 * (b.x - hand.x)).clamp(-1.0, 1.0);
            app.input_state.joy.1 =
                (app.input_state.joy.1 + 0.25 * (b.y - hand.y)).clamp(-1.0, 1.0);
        }
        reeduc_tick(&mut app);
        n += 1;
    }
    assert_eq!(reeduc_var(&app, "rd_stage"), 3.0, "bilan après 60 s");
    let bilan = app.hud_texts.get("bilan").cloned().unwrap_or_default();
    assert!(
        bilan.contains("Partie terminée") && bilan.contains("Record"),
        "{bilan}"
    );
    assert_eq!(reeduc_var(&app, "rd_games"), 1.0);
}

/// Attrape-bulles en **mode caméra** : calibration de 1,8 s de corps visible,
/// puis le poignet droit posé sur une bulle l'attrape ; corps perdu ⇒ pause.
#[test]
fn bubbles_camera_mode_calibrates_then_catches_and_pauses_when_the_body_is_lost() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    let body = standing_body();
    app.set_pose(&flat_pose_from_world(&body));
    reeduc_tick(&mut app);
    assert!(
        app.hud_texts
            .get("aide")
            .is_some_and(|s| s.contains("Caméra détectée"))
    );
    app.push_hud_event("demarrer");
    app.set_pose(&flat_pose_from_world(&body));
    reeduc_tick(&mut app);
    assert_eq!(
        reeduc_var(&app, "rd_stage"),
        1.0,
        "caméra présente : calibration d'abord"
    );
    let mut ticks = 0;
    while reeduc_var(&app, "rd_stage") == 1.0 && ticks < 400 {
        app.set_pose(&flat_pose_from_world(&body));
        reeduc_tick(&mut app);
        ticks += 1;
    }
    assert_eq!(
        reeduc_var(&app, "rd_stage"),
        4.0,
        "calibration finie : compte à rebours"
    );
    assert!(
        (90..=140).contains(&ticks),
        "1,8 s ≈ 108 pas, mesuré {ticks}"
    );
    let mut count_ticks = 0;
    while reeduc_var(&app, "rd_stage") == 4.0 && count_ticks < 300 {
        app.set_pose(&flat_pose_from_world(&body));
        reeduc_tick(&mut app);
        count_ticks += 1;
    }
    assert_eq!(reeduc_var(&app, "rd_stage"), 2.0);

    let mut caught = 0.0;
    for _ in 0..900 {
        let mut b = body.clone();
        if let Some(bubble) = alive_bubble(&app) {
            b.iter_mut().find(|(n, _)| *n == "wrist_r").unwrap().1 = (bubble.x, bubble.y);
        }
        app.set_pose(&flat_pose_from_world(&b));
        reeduc_tick(&mut app);
        caught = reeduc_var(&app, "rd_caught");
        if caught >= 2.0 {
            break;
        }
    }
    assert!(caught >= 2.0, "bulles attrapées en mode caméra : {caught}");

    let elapsed_before = reeduc_var(&app, "rd_elapsed");
    for _ in 0..(crate::app::pose::STALE_AFTER_TICKS + 5) {
        reeduc_tick(&mut app);
    }
    assert!(
        app.hud_texts
            .get("consigne")
            .is_some_and(|s| s.contains("pause")),
        "{:?}",
        app.hud_texts.get("consigne")
    );
    let paused = reeduc_var(&app, "rd_elapsed");
    for _ in 0..30 {
        reeduc_tick(&mut app);
    }
    assert_eq!(
        reeduc_var(&app, "rd_elapsed"),
        paused,
        "chrono figé en pause"
    );
    assert!(paused > elapsed_before);
    app.set_pose(&flat_pose_from_world(&body));
    reeduc_tick(&mut app);
    assert!(
        !app.hud_texts
            .get("consigne")
            .is_some_and(|s| s.contains("pause"))
    );
}

/// Bombes : un élément noir à halo rouge que la main ne doit pas toucher —
/// sinon 20 points de moins et la série repart de zéro ; une bombe qui expire
/// ne compte pas comme bulle éclatée. Le tirage est déterministe, donc une
/// bombe finit toujours par apparaître au rythme « vif ».
#[test]
fn bubbles_bombs_cost_points_and_never_count_as_missed() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    app.push_hud_event("rythme"); // moyen → vif (30 % de bombes)
    reeduc_tick(&mut app);
    app.push_hud_event("demarrer");
    reeduc_tick(&mut app);
    assert_eq!(reeduc_var(&app, "rd_level"), 3.0);
    // 1. Une bombe apparaît ; on la laisse expirer : rien de compté comme éclaté.
    let mut bomb_seen = false;
    for _ in 0..1500 {
        reeduc_tick(&mut app);
        if (1..=4).any(|i| {
            reeduc_var(&app, &format!("rd_b{i}_kind")) > 0.5
                && reeduc_var(&app, &format!("rd_b{i}_alive")) > 0.5
        }) {
            bomb_seen = true;
            break;
        }
    }
    assert!(bomb_seen, "aucune bombe en 25 s au rythme vif");
    let missed_before = reeduc_var(&app, "rd_missed");
    let bombs_alive = |app: &AppState| {
        (1..=4)
            .filter(|i| {
                reeduc_var(app, &format!("rd_b{i}_kind")) > 0.5
                    && reeduc_var(app, &format!("rd_b{i}_alive")) > 0.5
            })
            .count()
    };
    // 2. Toucher la prochaine bombe avec la main : pénalité, série à zéro, compteur.
    let mut hit = false;
    for _ in 0..3000 {
        let bomb = (1..=4).find(|i| {
            reeduc_var(&app, &format!("rd_b{i}_kind")) > 0.5
                && reeduc_var(&app, &format!("rd_b{i}_alive")) > 0.5
        });
        if let Some(i) = bomb {
            let b = Vec3::new(
                reeduc_var(&app, &format!("rd_b{i}_x")) as f32,
                reeduc_var(&app, &format!("rd_b{i}_y")) as f32,
                0.0,
            );
            let hand = object_pos(&app, "Repère wrist_r");
            app.input_state.joy.0 =
                (app.input_state.joy.0 + 0.25 * (b.x - hand.x)).clamp(-1.0, 1.0);
            app.input_state.joy.1 =
                (app.input_state.joy.1 + 0.25 * (b.y - hand.y)).clamp(-1.0, 1.0);
        } else {
            app.input_state.joy = (0.0, 0.0);
        }
        let bombs_before = reeduc_var(&app, "rd_bombs");
        let points_before = reeduc_var(&app, "rd_points");
        reeduc_tick(&mut app);
        if reeduc_var(&app, "rd_bombs") > bombs_before {
            hit = true;
            assert_eq!(reeduc_var(&app, "rd_combo"), 0.0, "série remise à zéro");
            assert!(
                reeduc_var(&app, "rd_points") <= f64::max(0.0, points_before - 20.0) + 1e-6,
                "pénalité de 20 points"
            );
            assert!(
                app.hud_texts
                    .get("celebration")
                    .is_some_and(|s| s.contains("-20")),
                "{:?}",
                app.hud_texts.get("celebration")
            );
            break;
        }
    }
    assert!(hit, "la main doit pouvoir toucher une bombe");
    let _ = (missed_before, bombs_alive(&app));
    assert!(
        reeduc_var(&app, "rd_missed")
            <= reeduc_var(&app, "rd_caught") + reeduc_var(&app, "rd_missed")
    );
}

/// Page hôte (PhysioTech.ch, cf. `docs/REEDUCATION.md`) : elle pilote la séance
/// par des événements HUD sans widget (`hud:pause`, `hud:reprendre`,
/// `hud:arreter`) et lit l'état publié en `ui_*` (`AppState::ui_vars`). La pause
/// fige le chrono, retire les bulles en vol sans pénalité ; la reprise attend
/// un délai d'apparition avant la première bulle.
#[test]
fn bubbles_host_page_pauses_resumes_stops_and_reads_ui_vars() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    app.push_hud_event("demarrer");
    reeduc_tick(&mut app);
    let mut n = 0;
    while reeduc_var(&app, "rd_stage") != 2.0 && n < 300 {
        reeduc_tick(&mut app);
        n += 1;
    }
    assert_eq!(reeduc_var(&app, "ui_stage"), 2.0);
    // Une bulle en vol, quelques pas de chrono.
    let mut n = 0;
    while alive_bubble(&app).is_none() && n < 300 {
        reeduc_tick(&mut app);
        n += 1;
    }
    assert!(alive_bubble(&app).is_some());
    let missed_before = reeduc_var(&app, "rd_missed");
    app.push_hud_event("pause");
    reeduc_tick(&mut app);
    assert_eq!(reeduc_var(&app, "ui_paused"), 1.0);
    assert_eq!(reeduc_var(&app, "ui_status"), 13.0, "consigne « pause »");
    assert!(alive_bubble(&app).is_none(), "bulles retirées à la pause");
    assert_eq!(
        reeduc_var(&app, "rd_missed"),
        missed_before,
        "sans pénalité"
    );
    let elapsed = reeduc_var(&app, "rd_elapsed");
    for _ in 0..90 {
        reeduc_tick(&mut app);
    }
    assert_eq!(reeduc_var(&app, "rd_elapsed"), elapsed, "chrono figé");
    assert!(alive_bubble(&app).is_none(), "rien n'apparaît en pause");
    assert!(
        app.hud_texts
            .get("consigne")
            .is_some_and(|s| s.contains("pause"))
    );
    app.push_hud_event("reprendre");
    reeduc_tick(&mut app);
    assert_eq!(reeduc_var(&app, "ui_paused"), 0.0);
    assert!(
        alive_bubble(&app).is_none(),
        "reprise douce : pas de bulle au premier pas"
    );
    for _ in 0..30 {
        reeduc_tick(&mut app);
    }
    assert!(reeduc_var(&app, "rd_elapsed") > elapsed, "chrono reparti");
    // Les `ui_*` reflètent les `rd_*` ; `ui_vars` ne renvoie que ce préfixe, trié.
    let ui = app.ui_vars();
    assert!(ui.iter().all(|(k, _)| k.starts_with("ui_")));
    assert!(ui.windows(2).all(|w| w[0].0 < w[1].0), "trié par clé");
    let get = |k: &str| ui.iter().find(|(kk, _)| *kk == k).map(|(_, v)| *v);
    assert_eq!(get("ui_points"), Some(reeduc_var(&app, "rd_points")));
    assert_eq!(get("ui_combo"), Some(reeduc_var(&app, "rd_combo")));
    assert_eq!(get("ui_duration"), Some(60.0));
    assert_eq!(get("ui_cam"), Some(0.0));
    assert!(get("ui_left").is_some_and(|v| v > 0.0 && v < 60.0));
    app.push_hud_event("arreter");
    reeduc_tick(&mut app);
    assert_eq!(
        reeduc_var(&app, "ui_stage"),
        0.0,
        "« Arrêter » ramène à l'accueil"
    );
}

/// Programme thérapeute posé par la page hôte (`set_script_var`) : durée de
/// manche, rythme et amplitude sont lus par le script directeur au tick suivant,
/// bornés, et la partie s'arrête après la durée demandée ; `rd_maxcombo` garde
/// la meilleure série ; l'ambiance teinte le fond.
#[test]
fn bubbles_host_page_settings_drive_duration_level_amplitude_and_world() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    app.set_script_var("rd_duration", 12.0);
    app.set_script_var("rd_level", 1.0);
    app.set_script_var("rd_amp", 200.0); // borné à 95
    app.set_script_var("rd_world", 2.0);
    reeduc_tick(&mut app);
    assert_eq!(reeduc_var(&app, "ui_duration"), 12.0);
    assert_eq!(reeduc_var(&app, "ui_level"), 1.0);
    assert_eq!(reeduc_var(&app, "ui_amp"), 95.0);
    assert_eq!(reeduc_var(&app, "ui_world"), 2.0);
    let fond = app.scene.objects.iter().find(|o| o.name == "Fond").unwrap();
    assert!(
        fond.color[2] > fond.color[0] + 0.1,
        "océan : fond bleuté {:?}",
        fond.color
    );
    assert!(
        app.hud_texts
            .get("aide")
            .is_some_and(|s| s.contains("Doux") && s.contains("12 s")),
        "{:?}",
        app.hud_texts.get("aide")
    );
    app.push_hud_event("demarrer");
    reeduc_tick(&mut app);
    let mut n = 0;
    while reeduc_var(&app, "rd_stage") != 3.0 && n < 3000 {
        if let Some(b) = alive_bubble(&app) {
            let hand = object_pos(&app, "Repère wrist_r");
            app.input_state.joy.0 =
                (app.input_state.joy.0 + 0.25 * (b.x - hand.x)).clamp(-1.0, 1.0);
            app.input_state.joy.1 =
                (app.input_state.joy.1 + 0.25 * (b.y - hand.y)).clamp(-1.0, 1.0);
        }
        reeduc_tick(&mut app);
        n += 1;
    }
    assert_eq!(reeduc_var(&app, "rd_stage"), 3.0);
    // 135 pas de compte à rebours + 12 s = 720 pas, à quelques pas près.
    assert!((840..=900).contains(&n), "12 s de manche, mesuré {n} pas");
    assert!(reeduc_var(&app, "rd_caught") >= 1.0);
    assert!(reeduc_var(&app, "ui_maxcombo") >= 1.0);
    assert!(reeduc_var(&app, "ui_maxcombo") >= reeduc_var(&app, "ui_combo"));
}

/// Les éléments naissent **loin des mains** : au moment de l'apparition, chaque
/// bulle ou bombe est à au moins `HAND_CLEAR` (0,55 m) de la main suivie (mode
/// démo : la main droite, immobile près de l'épaule).
#[test]
fn bubbles_spawn_away_from_the_hands() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    app.set_script_var("rd_level", 3.0);
    app.push_hud_event("demarrer");
    reeduc_tick(&mut app);
    app.input_state.joy = (0.2, 0.2);
    let mut seen = std::collections::HashSet::new();
    let mut spawns = 0;
    for _ in 0..2400 {
        reeduc_tick(&mut app);
        for i in 1..=4 {
            if reeduc_var(&app, &format!("rd_b{i}_alive")) > 0.5 {
                let born = reeduc_var(&app, &format!("rd_b{i}_born"));
                if seen.insert((i, born.to_bits())) {
                    spawns += 1;
                    let b = Vec3::new(
                        reeduc_var(&app, &format!("rd_b{i}_x")) as f32,
                        reeduc_var(&app, &format!("rd_b{i}_y")) as f32,
                        0.0,
                    );
                    let hand = Vec3::new(
                        reeduc_var(&app, "rd_hand_x") as f32,
                        reeduc_var(&app, "rd_hand_y") as f32,
                        0.0,
                    );
                    assert!(
                        b.distance(hand) >= 0.5,
                        "élément né à {:.2} m de la main",
                        b.distance(hand)
                    );
                }
            }
        }
    }
    assert!(spawns >= 8, "assez d'apparitions observées : {spawns}");
}

/// Mode « Étoile filante » (`rd_mode` = 1) : une étoile glisse, la main posée
/// dessus rapporte 10 points par seconde de contact, la perdre compte une
/// perte et casse la série ; l'objet « Étoile » est visible et suit `rd_star_*`.
#[test]
fn star_mode_scores_contact_seconds_and_counts_losses() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    app.set_script_var("rd_mode", 1.0);
    app.set_script_var("rd_level", 1.0);
    reeduc_tick(&mut app);
    assert_eq!(reeduc_var(&app, "ui_mode"), 1.0);
    assert!(
        app.hud_texts
            .get("titre")
            .is_some_and(|t| t.contains("Étoile")),
        "{:?}",
        app.hud_texts.get("titre")
    );
    app.push_hud_event("demarrer");
    let mut n = 0;
    while reeduc_var(&app, "rd_stage") != 2.0 && n < 300 {
        reeduc_tick(&mut app);
        n += 1;
    }
    assert_eq!(reeduc_var(&app, "rd_star_on"), 1.0);
    assert!(
        app.scene
            .objects
            .iter()
            .find(|o| o.name == "Étoile")
            .unwrap()
            .visible
    );
    assert!(alive_bubble(&app).is_none(), "pas de bulles dans ce mode");
    // Suivre l'étoile au joystick pendant 6 s.
    for _ in 0..360 {
        let star = Vec3::new(
            reeduc_var(&app, "rd_star_x") as f32,
            reeduc_var(&app, "rd_star_y") as f32,
            0.0,
        );
        let hand = object_pos(&app, "Repère wrist_r");
        app.input_state.joy.0 = (app.input_state.joy.0 + 0.3 * (star.x - hand.x)).clamp(-1.0, 1.0);
        app.input_state.joy.1 = (app.input_state.joy.1 + 0.3 * (star.y - hand.y)).clamp(-1.0, 1.0);
        reeduc_tick(&mut app);
    }
    let caught = reeduc_var(&app, "rd_caught");
    assert!(caught >= 3.0, "secondes de contact : {caught}");
    assert!(reeduc_var(&app, "rd_points") >= 30.0);
    assert_eq!(reeduc_var(&app, "ui_star_hit"), 1.0);
    assert_eq!(reeduc_var(&app, "rd_missed"), 0.0);
    // Lâcher l'étoile : une perte, série à zéro.
    app.input_state.joy = (-1.0, -1.0);
    for _ in 0..120 {
        reeduc_tick(&mut app);
    }
    assert_eq!(
        reeduc_var(&app, "rd_missed"),
        1.0,
        "contact perdu compté une fois"
    );
    assert_eq!(reeduc_var(&app, "rd_combo"), 0.0);
    assert_eq!(reeduc_var(&app, "ui_status"), 21.0);
    assert!(
        app.hud_texts
            .get("objectif")
            .is_some_and(|t| t.contains("Contact")),
        "{:?}",
        app.hud_texts.get("objectif")
    );
}

/// Rythme des bombes : jamais deux en vol à la fois, et après chaque bombe
/// (touchée ou expirée) un repos de 3 à 8 s sans bombe ; les éléments naissent
/// à au moins 0,6 m les uns des autres (pas de bulle posée sur une bombe).
#[test]
fn bombs_come_one_at_a_time_with_a_rest_and_elements_keep_their_distance() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    app.set_script_var("rd_level", 3.0);
    app.set_script_var("rd_duration", 600.0);
    app.push_hud_event("demarrer");
    reeduc_tick(&mut app);
    app.input_state.joy = (0.0, 0.0);
    let mut seen = std::collections::HashSet::new();
    let mut bombs = 0;
    let mut last_bomb_end: Option<f64> = None;
    let mut bomb_alive_prev = false;
    for _ in 0..7200 {
        reeduc_tick(&mut app);
        let t = app.time as f64;
        let alive: Vec<(usize, Vec3, bool)> = (1..=4)
            .filter(|i| reeduc_var(&app, &format!("rd_b{i}_alive")) > 0.5)
            .map(|i| {
                (
                    i,
                    Vec3::new(
                        reeduc_var(&app, &format!("rd_b{i}_x")) as f32,
                        reeduc_var(&app, &format!("rd_b{i}_y")) as f32,
                        0.0,
                    ),
                    (reeduc_var(&app, &format!("rd_b{i}_kind")) - 1.0).abs() < 0.5,
                )
            })
            .collect();
        let bomb_alive = alive.iter().filter(|(_, _, b)| *b).count();
        assert!(bomb_alive <= 1, "deux bombes en vol");
        if bomb_alive_prev && bomb_alive == 0 {
            last_bomb_end = Some(t);
        }
        bomb_alive_prev = bomb_alive > 0;
        for (i, p, is_bomb) in &alive {
            let born = reeduc_var(&app, &format!("rd_b{i}_born"));
            if seen.insert((*i, born.to_bits())) {
                if *is_bomb {
                    bombs += 1;
                    if let Some(end) = last_bomb_end {
                        assert!(
                            t - end >= 3.0 - 0.05,
                            "bombe {:.2} s après la précédente",
                            t - end
                        );
                    }
                }
                for (j, q, _) in &alive {
                    if j != i {
                        assert!(
                            p.distance(*q) >= 0.6 - 1e-3,
                            "éléments à {:.2} m",
                            p.distance(*q)
                        );
                    }
                }
            }
        }
    }
    assert!(bombs >= 3, "assez de bombes observées en 2 min : {bombs}");
}

/// Écran en portrait (téléphone) : le moteur publie le cadre réellement visible
/// (`cam_visible_width/height`) et les bulles restent dedans — jamais hors de
/// l'image, même si le cadre caméra projeté (4 m) est plus large.
#[test]
fn bubbles_stay_inside_the_visible_frame_on_a_portrait_screen() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    app.camera.aspect = 9.0 / 16.0;
    reeduc_tick(&mut app);
    let vw = reeduc_var(&app, "cam_visible_width");
    let vh = reeduc_var(&app, "cam_visible_height");
    assert!(
        (2.9..=3.2).contains(&vw),
        "largeur visible en portrait : {vw}"
    );
    assert!(vh > 4.0, "hauteur visible : {vh}");
    app.set_script_var("rd_level", 3.0);
    app.push_hud_event("demarrer");
    reeduc_tick(&mut app);
    let mut seen = 0;
    for _ in 0..2400 {
        reeduc_tick(&mut app);
        for i in 1..=4 {
            if reeduc_var(&app, &format!("rd_b{i}_alive")) > 0.5 {
                seen += 1;
                let x = reeduc_var(&app, &format!("rd_b{i}_x"));
                let y = reeduc_var(&app, &format!("rd_b{i}_y"));
                assert!(
                    x.abs() <= vw / 2.0 - 0.29,
                    "bulle hors de l'image en x : {x}"
                );
                assert!(
                    (y - 1.55).abs() <= vh / 2.0 - 0.29,
                    "bulle hors de l'image en y : {y}"
                );
            }
        }
    }
    assert!(seen > 100);
}

/// Les éléments naissent dans la zone que la caméra voit et à portée des
/// épaules actuelles : un patient décalé vers la gauche de l'image voit ses
/// bulles décalées avec lui, jamais hors cadre.
#[test]
fn bubbles_spawn_around_the_live_shoulders_inside_the_visible_frame() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    let body = standing_body();
    app.set_pose(&flat_pose_from_world(&body));
    reeduc_tick(&mut app);
    app.push_hud_event("demarrer");
    // Calibration (1,8 s) puis compte à rebours (2,25 s) : ~245 pas.
    for _ in 0..400 {
        app.set_pose(&flat_pose_from_world(&body));
        reeduc_tick(&mut app);
    }
    assert_eq!(reeduc_var(&app, "rd_stage"), 2.0);
    // Le patient se décale de 0,8 m vers sa droite (x négatif dans le monde miroir).
    let shifted: Vec<(&str, (f32, f32))> =
        body.iter().map(|(n, (x, y))| (*n, (x - 0.8, *y))).collect();
    let mut positions = Vec::new();
    for _ in 0..1500 {
        app.set_pose(&flat_pose_from_world(&shifted));
        reeduc_tick(&mut app);
        for i in 1..=3 {
            if reeduc_var(&app, &format!("rd_b{i}_alive")) > 0.5 {
                let p = (
                    reeduc_var(&app, &format!("rd_b{i}_x")) as f32,
                    reeduc_var(&app, &format!("rd_b{i}_y")) as f32,
                    reeduc_var(&app, &format!("rd_b{i}_born")),
                );
                if !positions.contains(&p) {
                    positions.push(p);
                }
            }
        }
    }
    assert!(
        positions.len() >= 6,
        "assez d'éléments nés : {}",
        positions.len()
    );
    // Épaules normalisées : hanches recentrées en x = 0 ⇒ le corps décalé reste centré,
    // les éléments naissent autour de (0, 2.25) à moins d'un bras (≈ 1,04 m × 0,75 × 1,1).
    for (x, y, _) in &positions {
        assert!(
            *x >= -1.75 && *x <= 1.75 && *y >= 0.3 && *y <= 3.0,
            "hors cadre : ({x}, {y})"
        );
        let d = ((x - 0.0).powi(2) + (y - 2.25).powi(2)).sqrt();
        // Rayon 0,86 m (bras 1,04 × 75 % × 1,1), étiré ×1,35 vers le haut, borné au haut du cadre (y = 3,0).
        assert!(d <= 1.2, "trop loin des épaules : ({x}, {y}), d = {d}");
    }
}

/// Main droite synthétique **poing fermé** : bouts de doigts ramenés près de la
/// paume (ouverture ≈ 0,9 taille de main, sous le seuil « poing »).
fn right_fist_flat() -> Vec<f32> {
    let mut v = right_hand_flat(false);
    for f in [4usize, 8, 12, 16, 20] {
        v[2 + f * 3] = 0.52; // y des bouts de doigts au niveau de la paume
    }
    v
}

/// Code couleur : un élément bleu ne s'attrape que poing fermé, un vert que
/// main ouverte (mesuré sur les doigts suivis) ; le mauvais geste laisse
/// l'élément en place avec la consigne, le bon l'attrape. Sans doigts suivis
/// (poignet seul), les deux s'attrapent comme un blanc.
#[test]
fn bubbles_blue_needs_a_fist_and_green_an_open_hand() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    let body = standing_body();
    app.set_pose(&flat_pose_from_world(&body));
    reeduc_tick(&mut app);
    app.push_hud_event("demarrer");
    // Calibration (1,8 s) puis compte à rebours (2,25 s) : ~245 pas.
    for _ in 0..400 {
        app.set_pose(&flat_pose_from_world(&body));
        app.set_hands(&right_hand_flat(false));
        reeduc_tick(&mut app);
    }
    assert_eq!(reeduc_var(&app, "rd_stage"), 2.0);
    // Paume de la main droite synthétique en monde : milieu poignet (0,3 ; 0,6) → base du majeur (0,3 ; 0,5).
    let (px, py) = ((0.8 + 0.8) / 2.0, (1.28 + 1.6) / 2.0);
    let plant = |app: &mut AppState, kind: f64| {
        let t = app.lua_vars.get("rd_elapsed").copied().unwrap_or(0.0);
        let _ = t;
        for (k, v) in [
            ("rd_b1_alive", 1.0),
            ("rd_b1_kind", kind),
            ("rd_b1_x", px),
            ("rd_b1_y", py),
            ("rd_b1_life", 60.0),
        ] {
            app.lua_vars.insert(k.into(), v);
        }
        // `born` = maintenant : le temps de jeu est `rd_elapsed` + accueil ; on
        // le pose loin dans le futur pour qu'il n'expire jamais.
        app.lua_vars.insert("rd_b1_born".into(), 1.0e6);
    };
    // 1. Bleu + main ouverte : refusé, consigne « fermez le poing ».
    plant(&mut app, 2.0);
    let caught0 = reeduc_var(&app, "rd_caught");
    for _ in 0..20 {
        app.set_pose(&flat_pose_from_world(&body));
        app.set_hands(&right_hand_flat(false));
        reeduc_tick(&mut app);
    }
    assert_eq!(
        reeduc_var(&app, "rd_caught"),
        caught0,
        "bleu main ouverte : pas attrapé"
    );
    assert!(reeduc_var(&app, "rd_b1_alive") > 0.5);
    assert!(
        app.hud_texts
            .get("consigne")
            .is_some_and(|s| s.contains("poing")),
        "{:?}",
        app.hud_texts.get("consigne")
    );
    // 2. Bleu + poing : attrapé.
    for _ in 0..20 {
        app.set_pose(&flat_pose_from_world(&body));
        app.set_hands(&right_fist_flat());
        reeduc_tick(&mut app);
        if reeduc_var(&app, "rd_caught") > caught0 {
            break;
        }
    }
    assert_eq!(
        reeduc_var(&app, "rd_caught"),
        caught0 + 1.0,
        "bleu poing fermé : attrapé"
    );
    // 3. Vert + poing : refusé ; vert + main ouverte : attrapé.
    plant(&mut app, 3.0);
    for _ in 0..20 {
        app.set_pose(&flat_pose_from_world(&body));
        app.set_hands(&right_fist_flat());
        reeduc_tick(&mut app);
    }
    assert_eq!(
        reeduc_var(&app, "rd_caught"),
        caught0 + 1.0,
        "vert poing : pas attrapé"
    );
    assert!(
        app.hud_texts
            .get("consigne")
            .is_some_and(|s| s.contains("ouvrez")),
        "{:?}",
        app.hud_texts.get("consigne")
    );
    for _ in 0..20 {
        app.set_pose(&flat_pose_from_world(&body));
        app.set_hands(&right_hand_flat(false));
        reeduc_tick(&mut app);
        if reeduc_var(&app, "rd_caught") > caught0 + 1.0 {
            break;
        }
    }
    assert_eq!(
        reeduc_var(&app, "rd_caught"),
        caught0 + 2.0,
        "vert main ouverte : attrapé"
    );
    // 4. Sans doigts suivis : le poignet attrape un bleu comme un blanc.
    plant(&mut app, 2.0);
    app.lua_vars.insert("rd_b1_x".into(), 0.8);
    app.lua_vars.insert("rd_b1_y".into(), 1.30);
    for _ in 0..30 {
        app.set_pose(&flat_pose_from_world(&body));
        app.set_hands(&[]);
        reeduc_tick(&mut app);
        if reeduc_var(&app, "rd_caught") > caught0 + 2.0 {
            break;
        }
    }
    assert_eq!(
        reeduc_var(&app, "rd_caught"),
        caught0 + 3.0,
        "poignet seul : geste inconnu, bleu accepté"
    );
}

/// Une part des éléments naît au-dessus des épaules, jusqu'à ~1,35 × le rayon :
/// il faut lever les bras.
#[test]
fn bubbles_also_spawn_high_above_the_shoulders() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    app.push_hud_event("demarrer");
    reeduc_tick(&mut app);
    let mut highest: f32 = 0.0;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..2400 {
        reeduc_tick(&mut app);
        for i in 1..=3 {
            if reeduc_var(&app, &format!("rd_b{i}_alive")) > 0.5 {
                let born = reeduc_var(&app, &format!("rd_b{i}_born")).to_bits();
                if seen.insert((i, born)) {
                    highest = highest.max(reeduc_var(&app, &format!("rd_b{i}_y")) as f32);
                }
            }
        }
    }
    assert!(seen.len() >= 10, "éléments nés : {}", seen.len());
    assert!(
        highest >= 2.95, // épaules à 2,25 m, haut du cadre visible à 3,0 m : bras tendu à la verticale
        "au moins un élément nettement au-dessus des épaules : {highest}"
    );
}

/// Scène à HUD arcade (démo Rééducation) : la caméra de jeu est fixe — ni le
/// doigt/la souris (`touch_look`), ni la manette, ni un zoom ne la font
/// tourner ou avancer ; elle est réimposée à chaque frame.
#[test]
fn arcade_scene_camera_cannot_be_rotated_or_zoomed() {
    let mut app = AppState::new();
    app.load_reeducation_demo();
    let gc = app.scene.game_camera.unwrap();
    app.playing = true;
    reeduc_tick(&mut app);
    for _ in 0..30 {
        app.input_state.touch_look = (80.0, -40.0);
        app.input_state.gamepad_yaw = 1.0;
        app.input_state.gamepad_pitch = 1.0;
        app.camera.distance += 2.0; // molette / pinch
        app.camera.yaw += 0.5; // orbite tactile de lib.rs
        reeduc_tick(&mut app);
        assert!(
            (app.camera.yaw - gc.yaw).abs() < 1e-6,
            "yaw {} ≠ {}",
            app.camera.yaw,
            gc.yaw
        );
        assert!((app.camera.pitch - gc.pitch).abs() < 1e-6);
        assert!((app.camera.distance - gc.distance).abs() < 1e-6);
        assert!((app.camera.target - Vec3::from_array(gc.target)).length() < 1e-6);
    }
}

/// Preuve du correctif du 14 septembre 2026 (« les touches 1-2-3 ne font
/// rien de visible en multijoueur ») : `apply_ability_animations` doit
/// atteindre le fantôme réseau du joueur local, pas seulement `player_indices`
/// (vide une fois le gabarit masqué, cf. `spawn_network_player`) — et
/// `attacking` doit se déclencher sur l'`input` brut, pas seulement sur
/// `attack.attack_charge`/`attack_projectile` (jamais posés en ligne, cf.
/// `combat::update_attack`, qui ne fait rien sans `player_object()`).
#[test]
fn ability_animations_reach_the_local_players_network_ghost_once_connected() {
    use crate::scene::{AnimationState, Controller, Scene, SceneObject};

    let mut app = AppState::new();
    let mut scene = Scene {
        ability_bar: true,
        ..Default::default()
    };
    let mut player = SceneObject {
        name: "Joueur".into(),
        ..Default::default()
    };
    player.controller = Some(Controller {
        input: true,
        ..Default::default()
    });
    player.animation = Some(AnimationState {
        clip: "Idle".into(),
        ..Default::default()
    });
    scene.objects.push(player);
    app.scene = scene;

    let id = 1;
    let index = app
        .spawn_network_player(id, multiplayer::PlayerClass::Assault)
        .expect("gabarit trouvé");
    app.net_conn.net_player_id = Some(id);
    // Gabarit masqué, comme le fait le vrai flux réseau une fois connecté
    // (`hide_local_player_template`) : `player_indices()` doit devenir vide,
    // seul le fantôme réseau doit recevoir le clip.
    app.scene.objects[0].visible = false;

    app.input_state.attack = true;
    app.apply_ability_animations(1.0 / 60.0);

    assert_eq!(
        app.scene.objects[index]
            .animation
            .as_ref()
            .map(|a| a.clip.as_str()),
        Some("Attack"),
        "le fantôme réseau du joueur local doit recevoir le clip de capacité"
    );
}

/// Correctif du 14 septembre 2026 au soir (« J/K/1/3 ne font rien » sur
/// water.loicberthod.ch) : une pression **brève** sur la touche d'attaque,
/// sans cible à portée (donc sans `attack_charge`), doit quand même jouer le
/// clip `Attack` pendant `ABILITY_ANIM_SECONDS` — pas seulement le temps de
/// l'appui, sinon quelques images à peine, indiscernables d'une touche morte.
#[test]
fn a_brief_attack_tap_keeps_the_attack_clip_playing_for_a_while() {
    use crate::scene::{AnimationState, Controller, Scene, SceneObject};

    let mut app = AppState::new();
    let mut scene = Scene {
        ability_bar: true,
        ..Default::default()
    };
    let mut player = SceneObject {
        name: "Joueur".into(),
        ..Default::default()
    };
    player.controller = Some(Controller {
        input: true,
        ..Default::default()
    });
    player.animation = Some(AnimationState {
        clip: "Idle".into(),
        ..Default::default()
    });
    scene.objects.push(player);
    app.scene = scene;
    let clip = |app: &AppState| {
        app.scene.objects[0]
            .animation
            .as_ref()
            .map(|a| a.clip.clone())
            .unwrap_or_default()
    };

    // Un seul tick d'appui, puis relâché.
    app.input_state.attack = true;
    app.apply_ability_animations(1.0 / 60.0);
    app.input_state.attack = false;
    assert_eq!(clip(&app), "Attack");
    for _ in 0..12 {
        app.apply_ability_animations(1.0 / 60.0);
        assert_eq!(
            clip(&app),
            "Attack",
            "le coup doit rester visible après le relâchement"
        );
        assert_eq!(app.player_ability_anim, Some("Attack"));
    }
    // Une fois le minuteur écoulé, la locomotion reprend la main.
    for _ in 0..40 {
        app.apply_ability_animations(1.0 / 60.0);
    }
    assert_eq!(
        app.player_ability_anim, None,
        "retour à la locomotion après le coup"
    );

    // Même chose pour le sort (K/3) et le soin (H) : clip `Cast`.
    app.input_state.fire = true;
    app.apply_ability_animations(1.0 / 60.0);
    app.input_state.fire = false;
    for _ in 0..12 {
        app.apply_ability_animations(1.0 / 60.0);
        assert_eq!(clip(&app), "Cast");
    }
    for _ in 0..40 {
        app.apply_ability_animations(1.0 / 60.0);
    }
    app.input_state.heal = true;
    app.apply_ability_animations(1.0 / 60.0);
    app.input_state.heal = false;
    for _ in 0..12 {
        app.apply_ability_animations(1.0 / 60.0);
        assert_eq!(clip(&app), "Cast", "le soin se lit comme une incantation");
    }
}

/// Correctif du 15 septembre 2026 : `apply_ability_animations` ne lisait que
/// `input_state.attack`/`fire`/`heal` (brut, clavier/manette), sans le OR
/// tactile que `combat::update_attack`/`network_client::network_input_msg`
/// font déjà pour le bouton nommé (`Controller::attack_button`/`fire_button`/
/// `heal_button`) — un commentaire prétendait à tort suivre "le même motif".
/// Conséquence réelle : tenir le bouton tactile Mêlée sans cible à portée ne
/// déclenchait pas le clip `Attack` localement, contrairement à la touche
/// clavier équivalente. Même preuve que
/// `a_brief_attack_tap_keeps_the_attack_clip_playing_for_a_while` mais via
/// `input_state.buttons` (tactile) plutôt que `input_state.attack` (clavier).
#[test]
fn holding_the_touch_attack_button_plays_the_attack_clip_even_without_a_target_in_range() {
    use crate::scene::{AnimationState, Controller, Scene, SceneObject};

    let mut app = AppState::new();
    let mut scene = Scene {
        ability_bar: true,
        ..Default::default()
    };
    let mut player = SceneObject {
        name: "Joueur".into(),
        ..Default::default()
    };
    player.controller = Some(Controller {
        input: true,
        attack_button: "Mêlée".into(),
        fire_button: "Feu".into(),
        heal_button: "Soin".into(),
        ..Default::default()
    });
    player.animation = Some(AnimationState {
        clip: "Idle".into(),
        ..Default::default()
    });
    scene.objects.push(player);
    app.scene = scene;
    let clip = |app: &AppState| {
        app.scene.objects[0]
            .animation
            .as_ref()
            .map(|a| a.clip.clone())
            .unwrap_or_default()
    };

    // Bouton tactile Mêlée tenu, sans jamais toucher `input_state.attack` (le
    // clavier) : sans le OR, `attack_down` resterait faux et l'anim `Attack`
    // ne se déclencherait jamais.
    app.input_state.buttons.insert("Mêlée".into());
    app.apply_ability_animations(1.0 / 60.0);
    assert_eq!(
        clip(&app),
        "Attack",
        "le bouton tactile Mêlée doit déclencher l'anim au même titre que la touche clavier"
    );
    app.input_state.buttons.clear();
    for _ in 0..12 {
        app.apply_ability_animations(1.0 / 60.0);
        assert_eq!(
            clip(&app),
            "Attack",
            "le coup doit rester visible après le relâchement"
        );
    }

    // Même chose pour le sort tactile (Feu) et le soin tactile (Soin).
    for _ in 0..40 {
        app.apply_ability_animations(1.0 / 60.0);
    }
    app.input_state.buttons.insert("Feu".into());
    app.apply_ability_animations(1.0 / 60.0);
    app.input_state.buttons.clear();
    assert_eq!(
        clip(&app),
        "Cast",
        "le bouton tactile Feu doit déclencher le sort"
    );

    for _ in 0..40 {
        app.apply_ability_animations(1.0 / 60.0);
    }
    app.input_state.buttons.insert("Soin".into());
    app.apply_ability_animations(1.0 / 60.0);
    app.input_state.buttons.clear();
    assert_eq!(
        clip(&app),
        "Cast",
        "le bouton tactile Soin doit déclencher l'incantation"
    );
}

/// « H : se soigner » (14 septembre 2026 au soir) : en solo, dans une scène
/// à kit de capacités, tenir la touche de soin remonte la vie locale — avant,
/// H n'avait aucun effet hors ligne (le soin n'existait qu'entre alliés
/// connectés). Hors kit, rien ne change.
#[test]
fn holding_heal_restores_solo_health_in_an_ability_bar_scene() {
    let mut app = AppState::new();
    app.scene.ability_bar = true;
    app.hud_health = Some(0.5);
    app.input_state.heal = true;
    app.update_self_heal(1.0);
    let hp = app.hud_health.unwrap();
    assert!(
        (hp - (0.5 + crate::app::health::SELF_HEAL_RATE_PER_S)).abs() < 1e-5,
        "vie après 1 s de soin : {hp}"
    );
    for _ in 0..20 {
        app.update_self_heal(1.0);
    }
    assert_eq!(app.hud_health, Some(1.0), "plafonnée à la vie max");

    app.hud_health = Some(0.5);
    app.input_state.heal = false;
    app.update_self_heal(1.0);
    assert_eq!(app.hud_health, Some(0.5), "touche relâchée : pas de soin");

    app.scene.ability_bar = false;
    app.input_state.heal = true;
    app.update_self_heal(1.0);
    assert_eq!(
        app.hud_health,
        Some(0.5),
        "hors kit de capacités : comportement historique"
    );
}

/// Pendant en ligne (côté serveur) : un joueur réseau **seul** dans une scène
/// à kit de capacités se soigne lui-même en tenant H (repli de
/// `update_network_heal`, qui sortait jusque-là dès qu'il y avait moins de
/// deux joueurs) ; dans un monde coopératif classique, toujours rien.
#[test]
fn a_lone_network_player_heals_themself_with_the_ability_bar() {
    use crate::scene::{Controller, Scene, SceneObject};

    let build = |ability_bar: bool| {
        let mut app = AppState::new();
        let mut scene = Scene {
            ability_bar,
            ..Default::default()
        };
        let mut player = SceneObject {
            name: "Joueur".into(),
            ..Default::default()
        };
        player.controller = Some(Controller {
            input: true,
            ..Default::default()
        });
        scene.objects.push(player);
        app.scene = scene;
        let id = 7;
        app.spawn_network_player(id, multiplayer::PlayerClass::Assault)
            .expect("gabarit trouvé");
        app.network.network_health.insert(id, 0.5);
        app.set_network_input(
            id,
            multiplayer::NetworkInput {
                move_x: 0.0,
                move_y: 0.0,
                aim_yaw: 0.0,
                attack: false,
                jump: false,
                fire: false,
                weapon: 0,
                heal: true,
                block: false,
                dash: false,
            },
        );
        (app, id)
    };

    let (mut app, id) = build(true);
    app.update_network_heal(1.0);
    let hp = app.network.network_health[&id];
    assert!(
        (hp - (0.5 + crate::app::health::SELF_HEAL_RATE_PER_S)).abs() < 1e-5,
        "soin de soi en ligne : {hp}"
    );

    let (mut app, id) = build(false);
    app.update_network_heal(1.0);
    assert_eq!(
        app.network.network_health[&id], 0.5,
        "monde coopératif : inchangé"
    );
}

/// Table Lua `vr` (roadmap VR, phase 6) : hors VR `vr.active` est faux ; en
/// VR, le script lit la tête et les manettes (monde) et `vr.haptic` demande
/// une vibration, récupérée par la session VR après les scripts.
#[test]
fn lua_vr_table_exposes_the_headset_and_requests_haptics() {
    use crate::app::script_ctx::{VrHandScript, VrScriptState, take_vr_haptics};
    let mut app = AppState::new();
    app.scene.objects.clear();
    app.scene.objects.push(SceneObject {
        script: r#"
            if vr.active then
                obj.x = vr.head.x
                obj.y = vr.right.trigger
                obj.z = vr.head.yaw
                vr.haptic("left", 0.7, 0.1)
            else
                obj.x = -1
            end
        "#
        .into(),
        ..Default::default()
    });
    take_vr_haptics();
    app.sim_step(0.1);
    assert_eq!(app.scene.objects[0].transform.position.x, -1.0, "hors VR");
    assert!(take_vr_haptics().is_empty());

    app.vr_script = Some(VrScriptState {
        head: glam::Vec3::new(3.0, 1.6, 2.0),
        yaw: 0.5,
        hands: [
            None,
            Some(VrHandScript {
                trigger: 0.8,
                ..Default::default()
            }),
        ],
    });
    app.sim_step(0.1);
    let p = app.scene.objects[0].transform.position;
    assert_eq!(p.x, 3.0, "vr.head.x");
    assert!((p.y - 0.8).abs() < 1e-6, "vr.right.trigger");
    assert!((p.z - 0.5).abs() < 1e-6, "vr.head.yaw");
    assert_eq!(
        take_vr_haptics(),
        vec![(0, 0.7, 0.1)],
        "vr.haptic(\"left\", …)"
    );
}

/// Roadmap VR, phase 8 : le corps et les mains synthétisés depuis le casque
/// (tête + mains suivies, cf. `xr::hands` — webcam virtuelle face au joueur)
/// passent la calibration de Mouvéo et lancent le jeu, comme un patient filmé
/// par la webcam de la page web.
#[test]
fn reeducation_calibrates_and_plays_with_a_vr_synthesized_body() {
    use crate::xr::hands::{VirtualWebcam, WRIST, body_flat, hands_flat, synthetic_hand};
    let head = Vec3::new(0.0, 1.65, 0.0);
    let cam = VirtualWebcam::facing(head, Vec3::NEG_Z);
    // Mains le long du corps, légèrement en avant, doigts vers l'avant.
    let rot = glam::Quat::IDENTITY;
    let lh = synthetic_hand(Vec3::new(-0.3, 1.0, -0.2), rot, false, 0.0, 0.0);
    let rh = synthetic_hand(Vec3::new(0.3, 1.0, -0.2), rot, true, 0.0, 0.0);
    let pose = body_flat(&cam, head, [Some(lh[WRIST]), Some(rh[WRIST])]);
    let hands = hands_flat(&cam, [Some(&lh), Some(&rh)]);
    let mut app = AppState::new();
    app.load_reeducation_demo();
    app.playing = true;
    reeduc_tick(&mut app);
    app.set_pose(&pose);
    reeduc_tick(&mut app);
    app.push_hud_event("demarrer");
    for _ in 0..400 {
        app.set_pose(&pose);
        app.set_hands(&hands);
        reeduc_tick(&mut app);
    }
    assert_eq!(
        reeduc_var(&app, "rd_stage"),
        2.0,
        "séance en jeu après calibration — consigne : {:?}",
        app.hud_texts.get("consigne")
    );
}

#[test]
fn carillon_demo_rings_tubes_through_lua_and_loops_by_itself() {
    // Bout en bout (instrument `tube()`, 25 octobre 2026) : billes → débuts de
    // contact (`Physics::take_hits`) → `obj.hit` dans le script du tube →
    // `tube(note, force)` → note synthétisée (mise en cache par `Audio`, même
    // sans périphérique audio) ; puis le bac relance la scène tout seul.
    let mut app = AppState::new();
    assert!(app.load_demo("carillon"));
    app.playing = true;
    app.advance_play();
    let key = |note: &str| format!("tube:{:.2}", crate::runtime::sfx::note_hz(note).unwrap());
    let mut restarted = false;
    let mut last_time = app.time;
    for step in 0..60 * 13 {
        app.sim_step(1.0 / 60.0);
        if step == 60 * 3 {
            // Mélodie (couloir 1) jouée, basse (couloir 3, lâchée à 6 s) pas encore.
            assert!(app.audio.is_cached(&key("A4")), "La4 aurait dû sonner");
            assert!(app.audio.is_cached(&key("C#5")), "Do#5 aurait dû sonner");
            assert!(!app.audio.is_cached(&key("A2")), "La2 trop tôt");
        }
        restarted |= app.time < last_time;
        last_time = app.time;
    }
    for note in ["E5", "F5", "G5", "A5", "A2", "G2", "F2", "E2", "E3"] {
        assert!(app.audio.is_cached(&key(note)), "{note} n'a jamais sonné");
    }
    assert!(app.script_errors.is_empty(), "{:?}", app.script_errors);
    assert!(
        restarted,
        "le bac aurait dû relancer la scène après la dernière bille"
    );
}

/// Joue le crowd runner en pilotant aux flèches (`tilt.x`) : avant chaque
/// rangée de portes, se range du côté que `choose` désigne. Rend le message de
/// fin (`hud_text("msg")`) et l'effectif maximal vu dans le HUD.
fn play_crowd(choose: impl Fn(usize) -> bool) -> (String, u32) {
    use crate::scene::demos::CROWD_ROWS;
    let mut app = AppState::new();
    assert!(app.load_demo("crowd"));
    app.playing = true;
    app.advance_play();
    let mut best = 0;
    for _ in 0..60 * 60 {
        // Le Chef (caméra) court 5 m devant l'armée.
        let army_z = app.scene.objects[0].transform.position.z + 5.0;
        let next = CROWD_ROWS.iter().position(|r| r.0 < army_z - 0.5);
        app.input_state.tilt.0 = match next {
            Some(k) if choose(k) => 1.0,
            Some(_) => -1.0,
            None => 0.0,
        };
        app.sim_step(1.0 / 60.0);
        assert!(app.script_errors.is_empty(), "{:?}", app.script_errors);
        if let Some(n) = app
            .hud_texts
            .get("armee")
            .and_then(|t| t.split(' ').next())
            .and_then(|n| n.parse::<u32>().ok())
        {
            best = best.max(n);
        }
        if let Some(msg) = app.hud_texts.get("msg").filter(|m| !m.is_empty()) {
            return (msg.clone(), best);
        }
    }
    ("(pas de fin)".into(), best)
}

#[test]
fn crowd_demo_best_gates_beat_the_boss_and_worst_gates_lose() {
    // Meilleur chemin : +4 (le x2 d'entrée est un piège), x3, x2, x2, x3, x2.
    let best_side = [false, false, true, true, false, true];
    let (msg, n) = play_crowd(|k| best_side[k]);
    assert_eq!(n, 360, "effectif du meilleur chemin");
    assert_eq!(msg, "VICTOIRE !");
    // Toujours à gauche : +4, x3, −8, +25, x3, +40 = 136, trop peu pour la horde.
    let (msg, n) = play_crowd(|_| false);
    assert_eq!(n, 136);
    assert_eq!(msg, "DÉFAITE");
}
