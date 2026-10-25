//! RusteeGear — moteur 3D minimaliste (winit + wgpu).
//! Exposé en bibliothèque pour partager le point d'entrée entre desktop (bin)
//! et Android (cdylib `android_main`).

use std::collections::HashMap;
use std::sync::Arc;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::JsCast;
use winit::application::ApplicationHandler;
use winit::event::{
    DeviceEvent, ElementState, MouseButton, MouseScrollDelta, Touch, TouchPhase, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::CursorGrabMode;
use winit::window::{Window, WindowId};

pub mod app;
pub mod assets;
pub mod crash_log;
pub mod editor;
/// Manettes macOS via GameController (la lecture HID brute décode mal une Switch Pro en Bluetooth).
#[cfg(target_os = "macos")]
pub mod gamepad_mac;
pub mod gfx;
pub mod log_buffer;
pub mod net;
/// Pont de pilotage externe (TCP localhost, opt-in) — desktop uniquement, comme
/// le hot-reload d'assets : pas de socket serveur sur mobile/web.
#[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
pub mod pilot;
pub mod project;
pub mod racing;
pub mod runtime;
pub mod scene;
pub mod time_compat;
pub mod xr;

use app::input::InputEvent;
use app::{AppState, GizmoMode};
use gfx::renderer::Renderer;

#[derive(Default)]
struct App {
    renderer: Option<Renderer>,
    /// wasm32 uniquement (Sprint 114) : `Renderer::new` est asynchrone (WebGPU/
    /// `request_adapter`/`request_device` n'ont pas d'équivalent bloquant dans un
    /// navigateur, contrairement à `pollster::block_on` côté natif) — posé par la
    /// tâche lancée dans `resumed` via `wasm_bindgen_futures::spawn_local`, récupéré
    /// dans `renderer` au prochain événement via `adopt_pending_renderer`.
    #[cfg(target_arch = "wasm32")]
    pending_renderer: std::rc::Rc<std::cell::RefCell<Option<Renderer>>>,
    /// Première frame déjà signalée à la coquille web (`signal_web_ready`,
    /// roadmap post-audit UX v2 2026-09-04, 6.6).
    #[cfg(target_arch = "wasm32")]
    web_ready_signaled: bool,
    state: AppState,
    modifiers: winit::event::Modifiers,
    /// Dernier titre posé sur la fenêtre (cf. `AppState::window_title`) — on ne
    /// rappelle `set_title` que s'il change (appel système par frame sinon).
    last_title: String,

    // --- état tactile (éditeur / aperçu : 1 doigt = orbite, 2 = pinch) ---
    touches: HashMap<u64, (f64, f64)>,
    orbiting: bool,
    pinch: Option<f32>,

    // --- tactile réel du mode joueur (roadmap post-audit UX v2 2026-09-04, 5.1) ---
    /// Rôle et dernière position (points egui) de **chaque** doigt posé, par
    /// identifiant winit — egui ne suit qu'un pointeur, ce suivi séparé est ce
    /// qui permet stick + orbite ou stick + Feu en même temps. Le rôle est
    /// décidé au contact (`app::touch::TouchZones::role_at`) et gardé jusqu'au
    /// relâchement.
    touch_roles: HashMap<u64, (app::touch::TouchRole, egui::Pos2)>,

    // --- souris en mode joueur (roadmap v2 5.6) ---
    /// Curseur capturé et masqué pendant la partie (desktop/web) : la souris
    /// tourne alors la caméra sans cliquer, via `device_event`.
    cursor_grabbed: bool,
    /// Faux après un échec de capture (pointer lock refusé hors geste
    /// utilisateur sur le web, plateforme sans support) : on ne retente qu'au
    /// prochain clic plutôt qu'à chaque tour de boucle.
    cursor_grab_retry: bool,
    /// Fenêtre au premier plan (`WindowEvent::Focused`) — jamais de capture
    /// sans focus, et relâchée dès qu'il part.
    window_focused: bool,

    /// Poignée Android (`android_main`) : le rectangle de contenu — la zone non
    /// couverte par les barres système — sert de marges sûres (roadmap v2 5.4).
    #[cfg(target_os = "android")]
    android_app: Option<winit::platform::android::activity::AndroidApp>,

    /// Touches de déplacement actuellement enfoncées (WASD + flèches). Sert à
    /// recalculer `key_move`/`tilt` à partir de **toutes** les touches tenues
    /// à chaque pression/relâchement, plutôt que d'écraser l'axe avec la seule
    /// touche qui vient de changer — cf. `recompute_move_axes`.
    keys_held: std::collections::HashSet<winit::keyboard::KeyCode>,
    /// Touches d'action tenues (Espace/J/K/H) — cf. `recompute_action_buttons`.
    action_keys_held: std::collections::HashSet<winit::keyboard::KeyCode>,
    /// Touches de conduite tenues (HerRoad) — cf. `update_race_input`.
    race_keys: std::collections::HashSet<winit::keyboard::KeyCode>,
    /// Gâchettes analogiques de la manette (ZL/LT, ZR/RT), 0..1 — HerRoad.
    gamepad_triggers: (f32, f32),
    /// macOS : une manette GameController est active, `gilrs` (lecture HID brute, fausse en
    /// Bluetooth pour la Switch Pro) est alors ignoré.
    #[cfg(target_os = "macos")]
    mac_pad_active: bool,
    /// macOS : lecture GameController activée (désactivée par `RUSTEEGEAR_NO_GAMEPAD`).
    #[cfg(target_os = "macos")]
    mac_pad_enabled: bool,

    // --- caméra en vol au clic droit (analyse comparative 2026-09-04) ---
    /// Dernière position connue du curseur (pixels physiques) : les mouvements
    /// souris de `fly_look` sont des deltas, que winit ne fournit pas sur
    /// `CursorMoved` (positions absolues seulement).
    last_cursor: Option<(f64, f64)>,
    /// Le clic droit en cours a-t-il glissé (> `FLY_LOOK_DRAG_PX`) ? Sans
    /// glissement, le relâchement ouvre le menu contextuel comme avant ; avec,
    /// c'était un vol de caméra et aucun menu ne doit surgir au relâchement.
    right_drag_moved: bool,
    /// Distance cumulée (pixels) parcourue depuis l'appui du clic droit.
    right_drag_dist: f64,

    // --- manette (Sprint 110) ---
    /// `None` si aucune manette n'a pu être énumérée au lancement (pas de backend
    /// disponible) — le jeu reste jouable au clavier/tactile, cf. `resumed`.
    gilrs: Option<gilrs::Gilrs>,
    /// Boutons manette actuellement tenus, tous contrôleurs connectés confondus
    /// (pas de multi-manette local pour l'instant — un seul joueur par poste).
    gamepad_held: std::collections::HashSet<gilrs::Button>,
    /// Stick gauche brut (avant zone morte, cf. `app::input::apply_deadzone`).
    gamepad_axes: (f32, f32),
    /// Stick droit brut (avant zone morte) : x = visée/rotation, y = tangage
    /// caméra (cf. `PlayerInput::gamepad_pitch`).
    gamepad_axes_right: (f32, f32),
    /// États tenus au frame précédent des bascules manette (Menu/HUD) : la
    /// bascule se déclenche sur le front montant seulement — un bouton tenu
    /// n'ouvre/ferme qu'une fois.
    gamepad_menu_was_held: bool,
    gamepad_hud_was_held: bool,
    /// Coop (plateformer 2D à deux) : manette → joueur (0/1), attribuée à la
    /// première pression ; état de la manette du joueur 2 (`gamepad_held`/
    /// `gamepad_axes` restent ceux du joueur 1, et de tout le monde hors coop).
    gamepad_slots: std::collections::HashMap<gilrs::GamepadId, u8>,
    gamepad_held2: std::collections::HashSet<gilrs::Button>,
    gamepad_axes2: (f32, f32),

    // --- hot-reload des assets de projet (Sprint 111, desktop uniquement) ---
    /// Récepteur des événements du dossier d'assets (`assets::assets_dir()`) —
    /// gardé avec le `Watcher` qui l'alimente (cf. `resumed`) : abandonner le
    /// `Watcher` arrêterait la surveillance côté OS. `None` si le dossier était
    /// indisponible au lancement (`$HOME` absent) ou sur mobile.
    #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
    asset_watch: Option<(
        notify::RecommendedWatcher,
        std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    )>,

    // --- pont de pilotage externe (opt-in, cf. `pilot`) ---
    /// `None` tant que `--pilot`/`RUSTEEGEAR_PILOT` n'a pas été demandé (cas
    /// normal : aucune surface de commande externe ouverte par défaut).
    #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
    pilot: Option<pilot::PilotServer>,
    /// Instant du dernier `RedrawRequested` traité — détecte un rendu gelé
    /// (fenêtre occultée : macOS supprime les redraws) pour que le pont de
    /// pilotage continue de faire avancer le jeu, cf. `about_to_wait`.
    #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
    last_render: Option<std::time::Instant>,
}

/// Glissement cumulé (pixels physiques) au-delà duquel un clic droit tenu est
/// un vol de caméra et non un clic : sous ce seuil, le relâchement ouvre le
/// menu contextuel. Quelques pixels de tremblement de main ne doivent pas
/// avaler le menu.
const FLY_LOOK_DRAG_PX: f64 = 4.0;

/// Résout un axe (-1/0/1) à partir de l'état « tenu » des deux touches
/// opposées. Fonction pure, testable sans dépendre de winit ou d'une fenêtre
/// réelle.
///
/// Recalcule l'axe à partir de l'état actuel des **deux** touches à chaque
/// changement, plutôt que d'assigner directement la valeur de la seule touche
/// qui vient de changer — sinon relâcher une touche opposée à une autre
/// encore enfoncée remettrait l'axe à 0 au lieu de revenir à la direction
/// encore tenue (cf. docs/audits/misc.md pour le bug concret que ça évite).
/// Touches lues par la conduite de HerRoad.
fn is_race_key(code: winit::keyboard::KeyCode) -> bool {
    use winit::keyboard::KeyCode as K;
    matches!(
        code,
        K::ArrowUp
            | K::ArrowDown
            | K::ArrowLeft
            | K::ArrowRight
            | K::KeyW
            | K::KeyA
            | K::KeyS
            | K::KeyD
            | K::KeyQ
            | K::Space
            | K::Backspace
            | K::Delete
            | K::Enter
            | K::KeyR
            | K::KeyC
    )
}

fn axis_from_held(negative: bool, positive: bool) -> f32 {
    match (negative, positive) {
        (true, false) => -1.0,
        (false, true) => 1.0,
        // Ni l'une ni l'autre, ou les deux à la fois (s'annulent) : neutre.
        _ => 0.0,
    }
}

impl App {
    /// L'événement est-il l'un des raccourcis d'application que l'on ne laisse
    /// pas egui « consommer » depuis un champ texte (roadmap post-audit UX v2
    /// 2026-09-04, 4.3) ? Cmd+S / Cmd+Maj+S / Cmd+O / Cmd+N / Cmd+P / Cmd+Q
    /// seulement — pas Cmd+C/V/X/A/Z, que egui utilise pour éditer le texte.
    fn is_app_shortcut(&self, event: &WindowEvent) -> bool {
        use winit::keyboard::{KeyCode, PhysicalKey};
        let WindowEvent::KeyboardInput { event: key, .. } = event else {
            return false;
        };
        let st = self.modifiers.state();
        (st.control_key() || st.super_key())
            && matches!(
                key.physical_key,
                PhysicalKey::Code(
                    KeyCode::KeyS | KeyCode::KeyO | KeyCode::KeyN | KeyCode::KeyP | KeyCode::KeyQ
                )
            )
    }

    /// wasm32 uniquement : récupère le `Renderer` posé par la tâche asynchrone de
    /// `resumed` dès qu'il est prêt — cf. la doc de `pending_renderer`.
    #[cfg(target_arch = "wasm32")]
    fn adopt_pending_renderer(&mut self) {
        if self.renderer.is_none()
            && let Some(mut renderer) = self.pending_renderer.borrow_mut().take()
        {
            // `window.inner_size()` lu au tout début de `Renderer::new` (avant tout
            // `await`) peut ne pas encore refléter la taille réelle du canvas côté
            // navigateur — course avec la mise en page DOM constatée à l'écran (canvas
            // configuré à 1×1, étiré en un aplat de couleur par le CSS). On recale
            // avec la taille lue directement depuis `window` au moment de l'adoption,
            // une fois la tâche async forcément retombée après le premier tour de
            // boucle d'événements du navigateur.
            if let Some((w, h)) = web_sys::window().and_then(|win| {
                win.inner_width()
                    .ok()?
                    .as_f64()
                    .zip(win.inner_height().ok()?.as_f64())
            }) {
                let dpr = web_sys::window()
                    .map(|w| w.device_pixel_ratio())
                    .unwrap_or(1.0);
                let size = winit::dpi::PhysicalSize::new(
                    ((w * dpr) as u32).max(1),
                    ((h * dpr) as u32).max(1),
                );
                if size != renderer.size {
                    renderer.resize(size);
                }
            }
            self.state
                .set_viewport(renderer.size.width, renderer.size.height);
            self.renderer = Some(renderer);
        }
    }

    /// Traduit les événements tactiles : 1 doigt = orbit, 2 doigts = pinch-zoom.
    fn handle_touch(&mut self, touch: Touch) {
        let (x, y) = (touch.location.x, touch.location.y);
        match touch.phase {
            TouchPhase::Started | TouchPhase::Moved => {
                self.touches.insert(touch.id, (x, y));
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.touches.remove(&touch.id);
            }
        }

        match self.touches.len() {
            1 => {
                let Some(&(px, py)) = self.touches.values().next() else {
                    return;
                };
                if self.orbiting {
                    self.state
                        .handle_input(InputEvent::PointerMove { x: px, y: py });
                } else {
                    self.state
                        .handle_input(InputEvent::PointerMove { x: px, y: py });
                    self.state
                        .handle_input(InputEvent::PointerDown { pan: false });
                    self.orbiting = true;
                }
                self.pinch = None;
            }
            2 => {
                if self.orbiting {
                    self.state.handle_input(InputEvent::PointerUp);
                    self.orbiting = false;
                }
                let mut it = self.touches.values();
                let (Some(&a), Some(&b)) = (it.next(), it.next()) else {
                    return;
                };
                let d = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt() as f32;
                if let Some(prev) = self.pinch {
                    self.state.handle_input(InputEvent::Scroll {
                        delta: (d - prev) * 0.02,
                    });
                }
                self.pinch = Some(d);
            }
            _ => {
                if self.orbiting {
                    self.state.handle_input(InputEvent::PointerUp);
                    self.orbiting = false;
                }
                self.pinch = None;
            }
        }
    }

    /// Le mode joueur suit-il chaque doigt lui-même (roadmap post-audit UX v2
    /// 2026-09-04, 5.1) ? Même critère que le dessin du stick et des boutons
    /// (`run_player_overlay`) : mode Player, contrôles tactiles dans la scène,
    /// écran tactile. Sinon (éditeur, aperçu, desktop à la souris), les doigts
    /// vont à `handle_touch` (orbite/pinch) ou à egui.
    fn player_touch_tracking(&self) -> bool {
        self.state.player && self.state.scene.mobile.any() && self.state.touch_ui_active()
    }

    /// Un doigt en mode joueur (roadmap v2 5.1) : au contact, son rôle est
    /// décidé par la zone où il se pose (`PlayerInput::touch_zones`, publiées
    /// par le HUD à la frame précédente) — sauf si une fenêtre egui (pause,
    /// Paramètres, carte, boutons du haut) occupe ce point, ou si le jeu n'est
    /// pas en cours : le doigt est alors laissé à egui, qui l'a déjà reçu
    /// (`on_ui_event` transmet tout). Ensuite : le stick suit son doigt même
    /// hors du cercle, l'orbite cumule ses deltas dans `touch_look` (consommé
    /// par `update_effects`), un bouton reste tenu jusqu'au relâchement.
    ///
    /// Limite connue : egui ne voit comme pointeur que le **premier** doigt
    /// posé — un second doigt sur ⏸ pendant que le premier tient le stick
    /// n'est pas un clic pour egui. Les contrôles de jeu, eux, sont tous
    /// multi-doigts.
    fn handle_player_touch(&mut self, touch: Touch) {
        use app::touch::{PadKey, TouchRole, TouchStick, stick_vector};
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let ppp = renderer.ui_pixels_per_point().max(0.1);
        let p = egui::pos2(touch.location.x as f32 / ppp, touch.location.y as f32 / ppp);
        let egui_owns = renderer.ui_owns_point(p);
        let gameplay = self.state.playing && !self.state.paused && !self.state.welcome_pending;
        let platformer_pad = self.state.scene.mobile.platformer;
        let inp = &mut self.state.input_state;
        match touch.phase {
            TouchPhase::Started => {
                let role = match (&inp.touch_zones, gameplay && !egui_owns) {
                    (Some(zones), true) => zones.role_at(p),
                    _ => TouchRole::None,
                };
                if role == TouchRole::Stick {
                    // Un second doigt dans la zone du stick ne vole pas le
                    // stick au premier : il n'a pas de rôle.
                    if self
                        .touch_roles
                        .values()
                        .any(|(r, _)| *r == TouchRole::Stick)
                    {
                        self.touch_roles.insert(touch.id, (TouchRole::None, p));
                        return;
                    }
                    inp.touch_stick = Some(TouchStick { origin: p, pos: p });
                    inp.joy = (0.0, 0.0);
                }
                self.touch_roles.insert(touch.id, (role, p));
            }
            TouchPhase::Moved => {
                let Some((role, last)) = self.touch_roles.get_mut(&touch.id) else {
                    return;
                };
                let delta = p - *last;
                *last = p;
                match role {
                    TouchRole::Stick => {
                        let radius = inp.touch_zones.as_ref().map_or(55.0, |z| z.stick_radius);
                        if let Some(stick) = inp.touch_stick.as_mut() {
                            stick.pos = p;
                            inp.joy = stick_vector(stick.origin, p, radius);
                        }
                    }
                    TouchRole::Orbit => {
                        inp.touch_look.0 += delta.x;
                        inp.touch_look.1 += delta.y;
                    }
                    TouchRole::Button(_) | TouchRole::Pad(_) | TouchRole::None => {}
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if let Some((TouchRole::Stick, _)) = self.touch_roles.remove(&touch.id) {
                    inp.touch_stick = None;
                    inp.joy = (0.0, 0.0);
                }
            }
        }
        // Boutons, pavé et zone tactile : recalculés depuis **tous** les doigts
        // encore posés (même principe que `axis_from_held` pour le clavier) —
        // lever un doigt ne coupe pas un bouton qu'un autre tient encore.
        inp.buttons.clear();
        inp.touch_thrust = 0.0;
        inp.touch_turn = 0.0;
        if platformer_pad {
            // Schéma plateformer (`MobileControls::platformer`) : pas de stick,
            // ◀ ▶ écrivent l'axe X de `joy` (recalculé depuis tous les doigts).
            inp.joy = (0.0, 0.0);
        }
        for (role, _) in self.touch_roles.values() {
            match role {
                TouchRole::Button(name) => {
                    inp.buttons.insert(name.clone());
                }
                TouchRole::Pad(PadKey::Up) => inp.touch_thrust = 1.0,
                TouchRole::Pad(PadKey::Down) => inp.touch_thrust = -1.0,
                TouchRole::Pad(PadKey::Left) if platformer_pad => inp.joy.0 = -1.0,
                TouchRole::Pad(PadKey::Right) if platformer_pad => inp.joy.0 = 1.0,
                TouchRole::Pad(PadKey::Left) => inp.touch_turn = -1.0,
                TouchRole::Pad(PadKey::Right) => inp.touch_turn = 1.0,
                TouchRole::Stick | TouchRole::Orbit | TouchRole::None => {}
            }
        }
        if inp.touch_zones.as_ref().is_some_and(|z| z.touch_zone)
            && gameplay
            && !self.touch_roles.is_empty()
        {
            inp.buttons.insert("touch".to_string());
        }
    }

    /// Lâche tous les doigts suivis (fenêtre en arrière-plan, pause, accueil) :
    /// winit n'enverra pas leurs relâchements, le stick ne doit pas rester
    /// « poussé » (roadmap v2 5.1).
    fn release_player_touches(&mut self) {
        if self.touch_roles.is_empty() {
            return;
        }
        self.touch_roles.clear();
        let inp = &mut self.state.input_state;
        inp.touch_stick = None;
        inp.joy = (0.0, 0.0);
        inp.touch_thrust = 0.0;
        inp.touch_turn = 0.0;
        inp.touch_look = (0.0, 0.0);
        inp.buttons.clear();
    }

    /// Marges sûres système (roadmap post-audit UX v2 2026-09-04, 5.4), en
    /// pixels physiques `[haut, droite, bas, gauche]` — relues à chaque
    /// redimensionnement/rotation et au retour au premier plan :
    /// - iOS : `safeAreaInsets` de la fenêtre clé UIKit (encoche, indicateur
    ///   d'accueil), en points × facteur d'échelle ;
    /// - Android : rectangle de contenu de la `NativeActivity` (zone non
    ///   couverte par les barres système). Les insets de découpe d'écran
    ///   (`WindowInsets.displayCutout`, API Java) demanderaient JNI, absent
    ///   des dépendances : la marge de repli de la scène (`safe_area`) reste le
    ///   filet pour une encoche en paysage ;
    /// - web : `env(safe-area-inset-*)` lu par `getComputedStyle` sur un
    ///   élément sonde (non nul seulement avec `viewport-fit=cover` dans la
    ///   balise viewport de la page) ;
    /// - desktop : rien (`None`).
    fn refresh_safe_insets(&mut self) {
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let Some(window) = renderer.window.as_ref() else {
            return;
        };
        let insets = platform_safe_insets(
            window,
            #[cfg(target_os = "android")]
            self.android_app.as_ref(),
        );
        self.state.safe_insets_px = insets;
    }

    /// Capture/rend le curseur selon l'état du jeu (roadmap post-audit UX v2
    /// 2026-09-04, 5.6) : capturé et masqué en mode Player pendant une partie
    /// à la souris ; rendu à l'accueil, en pause, sur une fenêtre (Paramètres,
    /// aide, carte, journal), à la défaite/fin de manche, quand la fenêtre perd
    /// le focus, et jamais en Play de l'éditeur ni sur écran tactile.
    /// `Locked` d'abord (souris immobile, deltas via `device_event`), sinon
    /// `Confined` (X11) ; sur le web, `Locked` = `requestPointerLock`, qui
    /// peut être refusé hors geste utilisateur — on retente au prochain clic.
    fn update_cursor_grab(&mut self) {
        if cfg!(any(target_os = "ios", target_os = "android")) {
            return;
        }
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let Some(window) = renderer.window.as_ref() else {
            return;
        };
        let s = &self.state;
        let want = s.player
            && s.playing
            && !s.paused
            && !s.welcome_pending
            && !s.is_locally_defeated()
            && !s.is_lost()
            && !s.has_won()
            && !s.touch_ui_active()
            // HUD arcade (`Scene::arcade_hud`, démo Rééducation) : pas de caméra à
            // la souris, le curseur reste visible pour cliquer les boutons du HUD.
            && !(s.scene.arcade_hud && !s.scene.arcade_free_camera)
            && self.window_focused
            && !renderer.player_overlay_open();
        if want == self.cursor_grabbed {
            return;
        }
        if want {
            if !self.cursor_grab_retry {
                return;
            }
            let grabbed = window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined));
            match grabbed {
                Ok(()) => {
                    window.set_cursor_visible(false);
                    self.cursor_grabbed = true;
                }
                Err(e) => {
                    log::info!("Capture du curseur impossible ({e}) — la caméra suit le glissé.");
                    self.cursor_grab_retry = false;
                }
            }
        } else {
            if let Err(e) = window.set_cursor_grab(CursorGrabMode::None) {
                log::debug!("Libération du curseur : {e}");
            }
            window.set_cursor_visible(true);
            self.cursor_grabbed = false;
        }
    }

    /// Table de remapping manette courante, lue dans les paramètres persistés (cf.
    /// `editor::Editor::settings`) — valeurs par défaut si l'éditeur n'est pas encore
    /// initialisé (ne devrait pas arriver : `resumed` crée `Renderer`/`Editor` avant
    /// toute entrée manette possible).
    fn gamepad_bindings(&self) -> app::settings::GamepadBindings {
        self.renderer
            .as_ref()
            .and_then(|r| r.settings())
            .map(|s| s.gamepad.clone())
            .unwrap_or_default()
    }

    /// Commandes de conduite de HerRoad : gâchettes/boutons/stick de la manette (nomenclature
    /// Switch Pro : ZR/A accélère, ZL/B freine et recule, stick ou croix dirige, R/L frein à
    /// main, Y point de passage, X/+ recommencer, − caméra) combinés au clavier (flèches/WASD,
    /// Espace, Retour arrière, Entrée, C).
    fn update_race_input(&mut self) {
        use gilrs::Button as B;
        use winit::keyboard::KeyCode as K;
        if self.state.race.is_none() {
            return;
        }
        let k = |c: K| self.race_keys.contains(&c);
        let h = |b: B| self.gamepad_held.contains(&b);
        // Zone morte des gâchettes : une manette qui bruite ou repose légèrement appuyée ne
        // doit pas freiner/accélérer toute seule.
        let trigger = |v: f32| if v < 0.15 { 0.0 } else { v };
        let (lt, rt) = (
            trigger(self.gamepad_triggers.0),
            trigger(self.gamepad_triggers.1),
        );
        // Stick : zone morte 10 % puis courbe douce (précis au centre, plein à la butée).
        let curve = |v: f32| {
            let m = ((v.abs() - 0.1) / 0.9).clamp(0.0, 1.0);
            (0.35 * m + 0.65 * m * m).copysign(v)
        };
        let mut steer = curve(self.gamepad_axes.0);
        if h(B::DPadLeft) {
            steer -= 1.0;
        }
        if h(B::DPadRight) {
            steer += 1.0;
        }
        steer += axis_from_held(
            k(K::ArrowLeft) || k(K::KeyA) || k(K::KeyQ),
            k(K::ArrowRight) || k(K::KeyD),
        );
        let digital = |b: bool| if b { 1.0_f32 } else { 0.0 };
        let throttle = rt.max(digital(
            h(B::RightTrigger2) || h(B::East) || k(K::ArrowUp) || k(K::KeyW),
        ));
        let brake = lt.max(digital(
            h(B::LeftTrigger2) || h(B::South) || k(K::ArrowDown) || k(K::KeyS),
        ));
        self.state.input_state.race = app::race::RaceInput {
            throttle,
            brake,
            steer: steer.clamp(-1.0, 1.0),
            handbrake: h(B::RightTrigger) || h(B::LeftTrigger) || k(K::Space),
            respawn: h(B::West) || k(K::Backspace) || k(K::Delete),
            restart: h(B::North) || h(B::Start) || k(K::Enter) || k(K::KeyR),
            camera: h(B::Select) || h(B::RightThumb) || k(K::KeyC),
        };
    }

    /// Recalcule saut/attaque/tir/soin à partir de **toutes** les sources tenues
    /// (touches d'action clavier + boutons manette), même principe que
    /// `axis_from_held` pour les axes : combiner plutôt qu'écraser, sinon relâcher
    /// une des deux sources couperait l'action même si l'autre est encore tenue.
    fn recompute_action_buttons(&mut self) {
        self.update_race_input();
        use winit::keyboard::KeyCode;
        let bindings = self.gamepad_bindings();
        let gp = app::input::resolve_gamepad_input(
            &self.gamepad_held,
            self.gamepad_axes,
            self.gamepad_axes_right,
            &bindings,
        );
        let keys = &self.action_keys_held;
        let kb = self.state.keys;
        let inp = &mut self.state.input_state;
        inp.jump = keys.contains(&kb.jump) || gp.jump;
        // Plateformer 2D : n'importe quel bouton de façade saute (A/B/X/Y d'une
        // manette Switch, Xbox ou PlayStation — pas de mapping à apprendre).
        if self.state.scene.platformer.is_some() {
            use gilrs::Button::{East, North, South, West};
            let held = &self.gamepad_held;
            inp.jump |= held.contains(&South)
                || held.contains(&East)
                || held.contains(&North)
                || held.contains(&West);
        }
        inp.attack = keys.contains(&kb.attack) || gp.attack;
        inp.fire = keys.contains(&kb.fire) || gp.fire;
        inp.heal = keys.contains(&kb.heal) || gp.heal;
        // Bouclier/ruée (14 septembre 2026, `Scene::ability_bar` ; pendant
        // manette ajouté le 15 septembre 2026, `GamepadBindings::block`/`dash`) :
        // même motif que jump/attack/fire/heal ci-dessus (touche OU bouton
        // manette). Le tactile (`Controller::block_button`/`dash_button`)
        // n'est PAS fusionné ici : cette fonction ne tourne pas à chaque frame
        // (seulement sur événement clavier/manette), donc un joueur pur
        // tactile ne la déclencherait quasiment jamais. Le OR touche+tactile
        // est plutôt refait à chaque point de lecture, par-frame
        // (`combat::update_dash`, `simulation::apply_ability_animations`,
        // `network_client::network_input_msg`) — même motif que
        // `attack_button`/`fire_button`/`heal_button`. Ces points de lecture
        // héritent automatiquement de la source manette ajoutée ici, sans OR
        // supplémentaire à ajouter chez eux : ils lisent déjà
        // `self.input_state.block`/`.dash` posé ci-dessous.
        inp.block = keys.contains(&kb.block) || gp.block;
        inp.dash = keys.contains(&kb.dash) || gp.dash;
        // Kit de capacités 1-2-3-4 (14 septembre 2026, `Scene::ability_bar` —
        // démo Rivière & cascade) : 1 = coup de mêlée, 3 = sort à distance,
        // en plus des touches historiques J/K (qui continuent de fonctionner,
        // pas de régression pour un joueur habitué). 2/4 utilisent déjà
        // `kb.block`/`kb.dash` par défaut sur Digit2/Digit4 ci-dessus, rien à
        // ajouter ici pour ces deux-là.
        if self.state.scene.ability_bar {
            inp.attack |= keys.contains(&KeyCode::Digit1);
            inp.fire |= keys.contains(&KeyCode::Digit3);
            // G = jet de griffe (14 septembre 2026) : même action que l'attaque
            // (`update_attack`, mêlée/à distance selon `Controller::attack_range`) —
            // pas un nouveau système, juste un second déclencheur clavier. Les
            // griffes du personnage (`creature_ronde.glb`) sont déjà visibles en
            // permanence sur les mains et jouent déjà le clip `Attack` via
            // `AppState::apply_ability_animations` dès que `attack_charge`/
            // `attack_projectile` est actif, quelle que soit la touche d'origine.
            inp.attack |= keys.contains(&KeyCode::KeyG);
        }
        // Élévation caméra libre (Espace = monte, C = descend) — cf. `AppState::fly_cam`.
        // Pendant le vol au clic droit (`fly_look`), E monte et Q descend en plus
        // (convention Unity/Godot) ; hors vol, E/Q restent des raccourcis d'outil.
        let fly_look = self.state.fly_look;
        inp.fly_vertical = axis_from_held(
            keys.contains(&KeyCode::KeyC) || (fly_look && keys.contains(&KeyCode::KeyQ)),
            keys.contains(&KeyCode::Space) || (fly_look && keys.contains(&KeyCode::KeyE)),
        );
        inp.weapon_cycle = gp.weapon;
        // Style « action moderne » : stick gauche = intention de déplacement
        // relative à la caméra (comme `joy`/`key_move`), stick droit = caméra
        // libre (yaw + pitch), découplée du personnage.
        inp.gamepad_move = (gp.move_x, gp.move_y);
        inp.gamepad_yaw = gp.look_x;
        inp.gamepad_pitch = gp.look_y;
        // Bascules sur front montant (Select = masquer le HUD) — routées vers
        // l'éditeur via le renderer, seul accès. Start : fenêtre Multijoueur en
        // éditeur desktop, mais Paramètres en mode Player (Sprint 2, config
        // hors éditeur) — le mode Player n'a pas de fenêtre Multijoueur (écran
        // d'accueil et menu pause à la place, roadmap post-audit UX v2
        // 2026-09-04, 1.4), donc ce bouton y est libre pour un autre usage.
        if gp.menu
            && !self.gamepad_menu_was_held
            && let Some(r) = self.renderer.as_mut()
        {
            if self.state.player {
                r.toggle_player_settings();
            } else {
                r.toggle_multiplayer_window();
            }
        }
        if gp.hud
            && !self.gamepad_hud_was_held
            && let Some(r) = self.renderer.as_mut()
        {
            r.toggle_play_hud();
        }
        self.gamepad_menu_was_held = gp.menu;
        self.gamepad_hud_was_held = gp.hud;
        // Joueur 2 (coop) : sa manette seule — le clavier WASD passe par `key_move`.
        let gp2 = app::input::resolve_gamepad_input(
            &self.gamepad_held2,
            self.gamepad_axes2,
            (0.0, 0.0),
            &bindings,
        );
        let inp2 = &mut self.state.input_state2;
        inp2.jump = gp2.jump;
        // Même règle que le joueur 1 : en plateformer 2D, n'importe quel bouton de
        // façade saute (A sur une Switch est « East », pas « South »).
        if self.state.scene.platformer.is_some() {
            use gilrs::Button::{East, North, South, West};
            let held = &self.gamepad_held2;
            inp2.jump |= held.contains(&South)
                || held.contains(&East)
                || held.contains(&North)
                || held.contains(&West);
        }
        inp2.gamepad_move = (gp2.move_x, gp2.move_y);
    }

    /// Vide les événements `gilrs` en attente (branchement/débranchement, boutons,
    /// axes) et recalcule l'état combiné — appelé à chaque tour de boucle
    /// (`about_to_wait`), `gilrs` n'ayant pas de mécanisme de callback/event-loop
    /// propre à intégrer à celle de winit.
    /// macOS : lit les manettes par GameController (propre, contrairement à la lecture HID
    /// brute de `gilrs` pour une Switch Pro Bluetooth). Renvoie `true` si une manette est
    /// active — `poll_gamepad` laisse alors `gilrs` de côté.
    #[cfg(target_os = "macos")]
    fn poll_gamepad_mac(&mut self) -> bool {
        if !self.mac_pad_enabled {
            return false;
        }
        let pads = gamepad_mac::read_all();
        if pads.is_empty() {
            if self.mac_pad_active {
                // Toutes les manettes ont disparu : relâche tout.
                self.mac_pad_active = false;
                self.gamepad_held.clear();
                self.gamepad_held2.clear();
                self.gamepad_axes = (0.0, 0.0);
                self.gamepad_axes2 = (0.0, 0.0);
                self.gamepad_axes_right = (0.0, 0.0);
                self.gamepad_triggers = (0.0, 0.0);
                self.state.gamepad_hud.pads.clear();
                self.recompute_action_buttons();
            }
            return false;
        }
        // Les événements bruts (faux) de gilrs sont jetés, jamais interprétés.
        if let Some(g) = self.gilrs.as_mut() {
            while g.next_event().is_some() {}
        }
        self.mac_pad_active = true;
        self.state.gamepad_hud.unavailable = false;
        let coop = self.state.scene.platformer.is_some_and(|p| p.coop);
        let strongest = |a: (f32, f32), b: (f32, f32)| {
            if b.0.hypot(b.1) > a.0.hypot(a.1) {
                b
            } else {
                a
            }
        };
        let (mut held, mut held2) = (
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
        );
        let (mut axes, mut axes2, mut right) = ((0.0, 0.0), (0.0, 0.0), (0.0, 0.0));
        let mut trig = (0.0_f32, 0.0_f32);
        for (i, p) in pads.iter().enumerate() {
            if coop && i >= 1 {
                held2.extend(p.held.iter().copied());
                axes2 = strongest(axes2, p.left);
            } else {
                // Hors coop (ou 1re manette) : toutes les manettes pilotent le joueur 1, on
                // garde le stick le plus sollicité — l'autre manette éventuelle reste muette.
                held.extend(p.held.iter().copied());
                axes = strongest(axes, p.left);
                right = strongest(right, p.right);
                trig = (trig.0.max(p.lt), trig.1.max(p.rt));
            }
        }
        let near =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01;
        let changed = held != self.gamepad_held
            || held2 != self.gamepad_held2
            || !near(axes, self.gamepad_axes)
            || !near(axes2, self.gamepad_axes2)
            || !near(right, self.gamepad_axes_right)
            || (trig.0 - self.gamepad_triggers.0).abs() > 0.01
            || (trig.1 - self.gamepad_triggers.1).abs() > 0.01;
        // Journal de diagnostic (`HERROAD_PADLOG=1`) : ce que GameController rend, à chaque
        // changement — sert à vérifier le mapping des boutons sur une vraie manette.
        if changed && std::env::var_os("HERROAD_PADLOG").is_some() {
            let mut names: Vec<String> = held.iter().map(|b| format!("{b:?}")).collect();
            names.sort();
            log::info!(
                "PAD boutons={names:?} stickG=({:.2},{:.2}) stickD=({:.2},{:.2}) ZL={:.2} ZR={:.2} | course : gaz={:.2} frein={:.2} volant={:.2}",
                axes.0,
                axes.1,
                right.0,
                right.1,
                trig.0,
                trig.1,
                self.state.input_state.race.throttle,
                self.state.input_state.race.brake,
                self.state.input_state.race.steer
            );
        }
        let start_pressed = held.contains(&gilrs::Button::Start)
            && !self.gamepad_held.contains(&gilrs::Button::Start);
        self.gamepad_held = held;
        self.gamepad_held2 = held2;
        self.gamepad_axes = axes;
        self.gamepad_axes2 = axes2;
        self.gamepad_axes_right = right;
        self.gamepad_triggers = trig;
        if start_pressed && self.state.playing && self.state.scene.platformer.is_some() {
            self.state.restart_level();
        }
        let names: Vec<(String, u8)> = pads
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.clone(), if coop { i.min(1) as u8 + 1 } else { 1 }))
            .collect();
        if self.state.gamepad_hud.pads != names {
            log::info!(
                "Manettes (GameController) : {}",
                names
                    .iter()
                    .map(|(n, _)| n.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            self.state.gamepad_hud.pads = names;
        }
        if changed {
            self.recompute_action_buttons();
        }
        true
    }

    fn poll_gamepad(&mut self) {
        #[cfg(target_os = "macos")]
        if self.poll_gamepad_mac() {
            return;
        }
        let Some(gilrs) = self.gilrs.as_mut() else {
            return;
        };
        let coop = self.state.scene.platformer.is_some_and(|p| p.coop);
        let mut changed = false;
        // « Échanger J1 ↔ J2 » (panneau 🎮 Manettes) : slots inversés, états
        // tenus échangés avec eux.
        if std::mem::take(&mut self.state.gamepad_swap_requested) {
            for s in self.gamepad_slots.values_mut() {
                *s = 1 - *s;
            }
            std::mem::swap(&mut self.gamepad_held, &mut self.gamepad_held2);
            std::mem::swap(&mut self.gamepad_axes, &mut self.gamepad_axes2);
            changed = true;
        }
        while let Some(gilrs::Event { id, event, .. }) = gilrs.next_event() {
            // Diagnostic des mappings (Switch Pro/Joy-Con sur macOS…) : `RUST_LOG=motor3derust=debug`.
            log::debug!("manette {id:?} : {event:?}");
            // Coop : chaque manette est attribuée à un joueur à son premier événement
            // (connexion, bouton **ou stick** — attendre une pression de bouton
            // laissait deux joueurs au stick tous les deux sur le joueur 1) : la
            // première = joueur 1, la suivante = joueur 2, les autres joueur 2 aussi ;
            // hors coop, toutes les manettes pilotent le joueur 1 (historique).
            let slot = if !coop {
                0
            } else if let Some(&s) = self.gamepad_slots.get(&id) {
                s
            } else if matches!(event, gilrs::EventType::Disconnected) {
                0
            } else {
                let s = u8::from(self.gamepad_slots.values().any(|&s| s == 0));
                self.gamepad_slots.insert(id, s);
                log::info!("Manette {id:?} → joueur {}", s + 1);
                s
            };
            let (held, axes) = if slot == 1 {
                (&mut self.gamepad_held2, &mut self.gamepad_axes2)
            } else {
                (&mut self.gamepad_held, &mut self.gamepad_axes)
            };
            match event {
                // Diagnostic de branchement : nom + source du mapping. Une
                // Logitech F310/F710 a un commutateur X/D au dos — dans le
                // mauvais mode elle arrive sans mapping SDL (boutons/axes
                // fantaisistes) ou n'apparaît pas du tout selon l'OS ; ce log
                // est le seul indice pour le diagnostiquer sans deviner.
                gilrs::EventType::Connected => {
                    let pad = gilrs.gamepad(id);
                    log::info!(
                        "Manette connectée : « {} » (mapping : {:?}) — si les boutons ne \
                         répondent pas comme attendu (Logitech F310/F710), basculer le \
                         commutateur X/D au dos de la manette",
                        pad.name(),
                        pad.mapping_source()
                    );
                }
                gilrs::EventType::ButtonPressed(btn, _) => {
                    held.insert(btn);
                    changed = true;
                    // Plateformer 2D : Start / + (Switch) rejoue le niveau, comme R.
                    if matches!(btn, gilrs::Button::Start)
                        && self.state.playing
                        && self.state.scene.platformer.is_some()
                    {
                        self.state.restart_level();
                    }
                }
                gilrs::EventType::ButtonReleased(btn, _) => {
                    held.remove(&btn);
                    changed = true;
                }
                gilrs::EventType::ButtonChanged(gilrs::Button::LeftTrigger2, v, _) => {
                    self.gamepad_triggers.0 = v;
                    changed = true;
                }
                gilrs::EventType::ButtonChanged(gilrs::Button::RightTrigger2, v, _) => {
                    self.gamepad_triggers.1 = v;
                    changed = true;
                }
                gilrs::EventType::AxisChanged(gilrs::Axis::LeftStickX, v, _) => {
                    axes.0 = v;
                    changed = true;
                }
                gilrs::EventType::AxisChanged(gilrs::Axis::LeftStickY, v, _) => {
                    axes.1 = v;
                    changed = true;
                }
                gilrs::EventType::AxisChanged(gilrs::Axis::RightStickX, v, _) => {
                    self.gamepad_axes_right.0 = v;
                    changed = true;
                }
                gilrs::EventType::AxisChanged(gilrs::Axis::RightStickY, v, _) => {
                    self.gamepad_axes_right.1 = v;
                    changed = true;
                }
                gilrs::EventType::Disconnected => {
                    self.gamepad_triggers = (0.0, 0.0);
                    held.clear();
                    *axes = (0.0, 0.0);
                    self.gamepad_axes_right = (0.0, 0.0);
                    self.gamepad_slots.remove(&id);
                    changed = true;
                }
                _ => {}
            }
        }
        // Publication pour le HUD (nom + joueur), seulement quand quelque chose a bougé.
        if changed {
            let pads: Vec<(String, u8)> = gilrs
                .gamepads()
                .map(|(id, pad)| {
                    let slot = if coop {
                        self.gamepad_slots.get(&id).map_or(0, |s| s + 1)
                    } else {
                        1
                    };
                    (pad.name().to_string(), slot)
                })
                .collect();
            if self.state.gamepad_hud.pads != pads {
                self.state.gamepad_hud.pads = pads;
            }
        }
        if changed {
            self.recompute_action_buttons();
        }
    }

    /// Vide les événements du watcher d'assets en attente (Sprint 111) et invalide
    /// le cache de textures du renderer dès qu'un fichier a bougé — appelé à chaque
    /// tour de boucle, même principe que `poll_gamepad` (pas de callback à
    /// intégrer à l'event-loop de winit, `notify` livre sur son propre thread via
    /// un canal). Groupe tous les événements en attente en une seule invalidation
    /// plutôt qu'une par événement : un éditeur d'image écrit souvent plusieurs
    /// fois de suite (fichier temporaire + renommage) pour une seule retouche.
    #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
    fn poll_asset_hot_reload(&mut self) {
        let Some((_, rx)) = self.asset_watch.as_ref() else {
            return;
        };
        let mut changed = false;
        while rx.try_recv().is_ok() {
            changed = true;
        }
        if changed && let Some(renderer) = self.renderer.as_mut() {
            renderer.invalidate_asset_textures();
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.renderer.is_some() {
            return;
        }
        // `RUSTEEGEAR_NO_GAMEPAD=1` : ignore les manettes (tests pilotés
        // déterministes — une manette Bluetooth au repos peut émettre des axes).
        #[cfg(target_os = "macos")]
        if std::env::var_os("RUSTEEGEAR_NO_GAMEPAD").is_none() {
            gamepad_mac::init();
            self.mac_pad_enabled = true;
        }
        if self.gilrs.is_none() && std::env::var_os("RUSTEEGEAR_NO_GAMEPAD").is_none() {
            match gilrs::Gilrs::new() {
                Ok(g) => self.gilrs = Some(g),
                // Pas de backend manette sur cette plateforme/config (ex. CI sans
                // udev) : dégrade en silence, clavier/tactile restent utilisables.
                Err(e) => {
                    log::info!("Manette indisponible ({e}) — clavier/tactile seuls.");
                    self.state.gamepad_hud.unavailable = true;
                }
            }
        }
        #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
        if self.asset_watch.is_none() {
            self.asset_watch = start_asset_watch();
        }
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut attrs = Window::default_attributes()
            .with_title("RusteeGear")
            .with_inner_size(winit::dpi::LogicalSize::new(1024.0, 720.0));
        #[cfg(not(target_arch = "wasm32"))]
        {
            attrs = attrs.with_window_icon(load_window_icon());
        }
        // wasm32 : rattache la fenêtre au <canvas id="rustee-canvas"> de la page
        // hôte (cf. `packaging/web/index.html`) plutôt qu'un canvas créé/inséré tout
        // seul — la page garde le contrôle de sa mise en page.
        #[cfg(target_arch = "wasm32")]
        {
            use winit::platform::web::WindowAttributesExtWebSys;
            let canvas = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id("rustee-canvas"))
                .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok());
            // Remplace la taille par défaut (1024×720, pensée pour desktop) par celle
            // de la fenêtre du navigateur : winit pose `width`/`height` en style inline
            // sur le canvas, ce qui écrase le `width:100%; height:100%` de
            // `packaging/web/index.html` — sans ça, le canvas restait bloqué à
            // 1024×720 quelle que soit la taille réelle de la fenêtre Chrome (bande
            // noire sous le rendu, constaté à l'écran).
            if let Some((w, h)) = web_sys::window().and_then(|w| {
                w.inner_width()
                    .ok()?
                    .as_f64()
                    .zip(w.inner_height().ok()?.as_f64())
            }) {
                attrs = attrs.with_inner_size(winit::dpi::LogicalSize::new(w, h));
            }
            attrs = attrs.with_canvas(canvas);
        }
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                log::error!("Création de la fenêtre impossible : {e}");
                event_loop.exit();
                return;
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        match pollster::block_on(Renderer::new(window, self.state.player)) {
            Ok(renderer) => {
                self.state
                    .set_viewport(renderer.size.width, renderer.size.height);
                self.renderer = Some(renderer);
            }
            Err(e) => {
                log::error!("Initialisation du renderer impossible : {e}");
                event_loop.exit();
            }
        }
        // wasm32 : pas de `block_on` possible (le navigateur n'offre aucune attente
        // bloquante sur le thread principal) — la tâche écrit dans `pending_renderer`,
        // récupéré au prochain événement par `adopt_pending_renderer`.
        #[cfg(target_arch = "wasm32")]
        {
            let slot = self.pending_renderer.clone();
            let player = self.state.player;
            wasm_bindgen_futures::spawn_local(async move {
                match Renderer::new(window, player).await {
                    Ok(renderer) => *slot.borrow_mut() = Some(renderer),
                    Err(e) => log::error!("Initialisation du renderer impossible : {e}"),
                }
            });
        }
    }

    /// Mobile : la surface GPU devient invalide quand l'app passe en arrière-plan.
    /// On lâche le renderer ; `resumed` le reconstruira (l'état applicatif est préservé).
    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        self.release_player_touches();
        self.renderer = None;
    }

    /// Souris capturée en mode joueur (roadmap post-audit UX v2 2026-09-04,
    /// 5.6) : les deltas bruts (pixels physiques → points) nourrissent
    /// `touch_look` avec la sensibilité des Paramètres — même canal et même
    /// consommation par frame que l'orbite au doigt (`update_effects`).
    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: winit::event::DeviceId,
        event: DeviceEvent,
    ) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event
            && self.cursor_grabbed
        {
            let ppp = self
                .renderer
                .as_ref()
                .map_or(1.0, |r| r.ui_pixels_per_point())
                .max(0.1);
            let s = self.state.fx.mouse_sensitivity / ppp;
            self.state.input_state.touch_look.0 += dx as f32 * s;
            self.state.input_state.touch_look.1 += dy as f32 * s;
        }
    }

    /// Seul émetteur d'événements utilisateur : le réveil du pont de pilotage
    /// (`EventLoopProxy`, cf. `run()`). Rien à faire ici — `about_to_wait` suit
    /// immédiatement et draine les requêtes en attente.
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: ()) {}

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        #[cfg(target_arch = "wasm32")]
        self.adopt_pending_renderer();
        // Calculés avant d'emprunter `renderer` (cf. `consumed` plus bas).
        let app_shortcut = self.is_app_shortcut(&event);
        let player_touch = self.player_touch_tracking();
        // Un doigt a touché l'écran : l'interface tactile devient celle à
        // dessiner (`AppState::touch_ui_active`, roadmap post-audit UX v2
        // 2026-09-04, 1.1).
        if matches!(event, WindowEvent::Touch(_)) {
            self.state.touch_seen = true;
        }
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };

        // Tab en mode Player = classement tant qu'elle est tenue (roadmap v2
        // 1.6), lue **avant** egui : il consommait la touche pour déplacer le
        // focus entre widgets, et « Tab ne faisait rien ». Paramètres passent
        // par le menu pause.
        if self.state.player
            && let WindowEvent::KeyboardInput {
                event: key_event, ..
            } = &event
            && key_event.physical_key
                == winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::Tab)
        {
            self.state.roster_held = key_event.state == ElementState::Pressed;
            return;
        }

        // egui reçoit tout, en éditeur comme en mode Player (roadmap v2 1.1 :
        // l'overlay joueur — accueil, pause, aide — existe pour toute scène,
        // il n'est plus conditionné aux contrôles tactiles) ; un événement n'est
        // « consommé » pour le jeu que si un widget l'a effectivement utilisé.
        let consumed = renderer.on_ui_event(&event);
        // Raccourcis d'application (Cmd+S / Cmd+Maj+S / Cmd+O / Cmd+N / Cmd+P /
        // Cmd+Q) : egui les reçoit — et les déclarait « consommés » dès qu'un
        // champ texte avait le focus, donc Enregistrer ne marchait plus pendant
        // qu'on tapait un nom (roadmap post-audit UX v2 2026-09-04, 4.3). Il
        // n'en fait rien dans un champ texte, on les laisse donc passer. Cmd+C /
        // Cmd+V / Cmd+X / Cmd+A / Cmd+Z restent à egui : ce sont *ses* raccourcis
        // d'édition de texte.
        let consumed = consumed && !app_shortcut;

        match event {
            // Fermeture (croix de la fenêtre) : passe par `request_quit` — avec des
            // modifications non sauvegardées en éditeur, ça ouvre la confirmation
            // Enregistrer / Quitter sans enregistrer / Annuler au lieu de quitter
            // (Phase C, `sprint.19matin.md`) ; sinon on sort immédiatement.
            WindowEvent::CloseRequested => {
                self.state.request_quit();
                if self.state.should_quit {
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(size) => {
                renderer.resize(size);
                self.state.set_viewport(size.width, size.height);
                self.refresh_safe_insets();
            }
            // Doigts du mode joueur (roadmap v2 5.1) : **avant** la garde
            // `consumed` — egui déclare consommé tout doigt posé sur une zone
            // (les boutons du HUD, la carte…), or c'est `handle_player_touch`
            // qui décide, point par point, ce qui revient à egui et au jeu.
            WindowEvent::Touch(touch) if player_touch => {
                self.handle_player_touch(touch);
            }
            WindowEvent::RedrawRequested => {
                #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
                {
                    self.last_render = Some(std::time::Instant::now());
                }
                // Titre « Projet — scène • » (roadmap post-audit UX 2026-09-04, 1.4).
                #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
                {
                    let title = self.state.window_title();
                    if title != self.last_title {
                        if let Some(w) = renderer.window.as_ref() {
                            w.set_title(&title);
                        }
                        self.last_title = title;
                    }
                }
                renderer.render(&mut self.state);
                // Première frame présentée (roadmap post-audit UX v2
                // 2026-09-04, 6.6) : la coquille web (`packaging/web/index.html`)
                // masque son voile de chargement sur ce signal plutôt qu'après
                // un délai fixe — `window.__rusteegear_ready = true`.
                #[cfg(target_arch = "wasm32")]
                if !self.web_ready_signaled {
                    self.web_ready_signaled = true;
                    signal_web_ready();
                }
                // État de jeu lisible depuis la console du navigateur
                // (`window.__rusteegear_state`) : diagnostic d'une page qui
                // « tourne » sans que rien ne bouge (sim figée, pause, entrées).
                #[cfg(target_arch = "wasm32")]
                signal_web_state(&self.state);
                #[cfg(target_arch = "wasm32")]
                signal_web_vars(&self.state);
                // Fermeture demandée par le menu Fichier → Quitter.
                if self.state.should_quit {
                    event_loop.exit();
                }
                // Le ré-armement du redraw est centralisé dans `about_to_wait`
                // (indispensable sur iOS) : pas de double demande ici.
            }
            // Relâchement du clic droit : traité **avant** la garde `consumed` — le
            // curseur peut finir au-dessus d'un panneau egui pendant un vol de
            // caméra, et `fly_look` resterait sinon coincé à `true`.
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Right,
                ..
            } => {
                if self.state.fly_look {
                    self.state.fly_look = false;
                    // Les touches de vol (WASD/E/Q) ne doivent pas rester « tenues »
                    // pour la caméra une fois le bouton relâché : on recalcule les
                    // axes comme si tout avait été relâché côté caméra — les
                    // touches restent comptées pour le jeu (`keys_held` intact).
                    self.recompute_action_buttons();
                    if !self.right_drag_moved && !self.state.player && !self.state.playing {
                        // L'objet sous le curseur est sélectionné d'abord (roadmap
                        // post-audit UX v2 2026-09-04, 3.6) : le menu agit sur ce
                        // qu'on vise, pas sur une sélection antérieure.
                        self.state.select_under_cursor();
                        self.state.context_menu_request = true;
                    }
                }
            }
            _ if consumed => {}
            // Clic droit dans la vue 3D (édition seulement, pas au-dessus d'un
            // panneau egui — `consumed`) : **tenu**, c'est la caméra en vol
            // (souris = regard, WASD = déplacement, E/Q = monter/descendre, Maj =
            // vite — analyse comparative 2026-09-04, convention Unity/Godot) ;
            // **relâché sans avoir glissé**, c'est le menu contextuel (roadmap
            // post-audit UX 2026-09-04, 5.4), qui s'ouvrait avant dès l'appui.
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } if !consumed && !self.state.player && !self.state.playing => {
                self.state.fly_look = true;
                self.state.fly_boost = self.modifiers.state().shift_key();
                self.right_drag_moved = false;
                self.right_drag_dist = 0.0;
            }
            // Curseur capturé (roadmap v2 5.6) : la caméra suit `device_event`,
            // pas le glissé — un clic ne doit pas lancer l'orbite de `picking`.
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } if self.cursor_grabbed => {}
            WindowEvent::MouseInput {
                state: btn_state,
                button: button @ (MouseButton::Left | MouseButton::Middle),
                ..
            } => {
                // Un clic est un geste utilisateur : la capture refusée plus
                // tôt (pointer lock web) peut être retentée.
                if btn_state == ElementState::Pressed {
                    self.cursor_grab_retry = true;
                }
                let ev = if btn_state == ElementState::Pressed {
                    // Cmd/Maj enfoncé au clic = sélection additive (multi-sélection 3D).
                    let st = self.modifiers.state();
                    self.state
                        .set_additive(st.control_key() || st.super_key() || st.shift_key());
                    // Clic milieu ou Maj+glisser = pan caméra, quel que soit l'outil
                    // (un simple Maj+clic sans glisser reste une sélection additive).
                    InputEvent::PointerDown {
                        pan: button == MouseButton::Middle || st.shift_key(),
                    }
                } else {
                    InputEvent::PointerUp
                };
                self.state.handle_input(ev);
            }
            WindowEvent::CursorMoved { position, .. } => {
                // Touche modificatrice de snap (Ctrl, Sprint 112) : lue à chaque
                // mouvement plutôt que sur `ModifiersChanged` seul — sinon tenir Ctrl
                // *avant* de commencer un glissé de gizmo ne serait vu qu'au prochain
                // changement de modificateur, potentiellement jamais pendant ce glissé.
                self.state
                    .set_snap_modifier(self.modifiers.state().control_key());
                // Caméra en vol (clic droit tenu) : delta souris → regard, cf.
                // `AppState::fly_look_delta`. Le premier mouvement après l'appui
                // n'a pas de position précédente fiable si le curseur vient d'un
                // autre panneau : `last_cursor` est toujours rafraîchi, le delta
                // ne sert que si les deux positions sont connues.
                if self.state.fly_look
                    && let Some((lx, ly)) = self.last_cursor
                {
                    let (dx, dy) = (position.x - lx, position.y - ly);
                    self.right_drag_dist += dx.abs() + dy.abs();
                    if self.right_drag_dist > FLY_LOOK_DRAG_PX {
                        self.right_drag_moved = true;
                    }
                    self.state.fly_boost = self.modifiers.state().shift_key();
                    self.state.fly_look_delta(dx as f32, dy as f32);
                }
                self.last_cursor = Some((position.x, position.y));
                // Curseur capturé en `Confined` (roadmap v2 5.6) : le curseur
                // bouge encore, mais la caméra est déjà nourrie par
                // `device_event` — pas de second chemin.
                if !self.cursor_grabbed {
                    self.state.handle_input(InputEvent::PointerMove {
                        x: position.x,
                        y: position.y,
                    });
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let d = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 * 0.05,
                };
                self.state.handle_input(InputEvent::Scroll { delta: d });
            }
            // En Player avec des contrôles tactiles actifs (joystick, croix
            // directionnelle, boutons), un doigt ne doit **jamais** faire orbiter
            // la caméra à la place d'agir sur un contrôle — même si `consumed`
            // (egui) ne l'a pas repéré cette frame précise. Un appui immobile sur
            // un bouton (la croix directionnelle, contrairement au joystick, ne
            // génère quasiment aucun `TouchPhase::Moved` une fois le doigt posé)
            // peut laisser l'état « survolé/enfoncé » d'egui en retard d'une frame :
            // sans cette garde, ce trou laisserait passer le toucher jusqu'à
            // l'orbite caméra, qui bougerait la vue au lieu de déplacer le
            // personnage. L'orbite tactile reste réservée à l'éditeur/l'aperçu
            // (sans contrôles mobiles).
            // Les doigts du mode joueur sont partis plus haut (`player_touch_tracking`).
            WindowEvent::Touch(touch) => self.handle_touch(touch),
            WindowEvent::ModifiersChanged(m) => self.modifiers = m,
            // Fenêtre quittée Tab enfoncée : winit n'enverra pas le relâchement,
            // le classement (roadmap v2 1.6) ne doit pas rester affiché — ni un
            // doigt suivi (roadmap v2 5.1) ; le curseur est rendu (5.6).
            WindowEvent::Focused(false) => {
                self.state.roster_held = false;
                self.window_focused = false;
                self.release_player_touches();
                self.update_cursor_grab();
            }
            WindowEvent::Focused(true) => {
                self.window_focused = true;
                self.cursor_grab_retry = true;
                self.refresh_safe_insets();
            }
            WindowEvent::KeyboardInput {
                event: key_event, ..
            } => {
                use winit::keyboard::{KeyCode, PhysicalKey};
                if key_event.state == ElementState::Pressed
                    && let PhysicalKey::Code(code) = key_event.physical_key
                {
                    let st = self.modifiers.state();
                    let cmd = st.control_key() || st.super_key();
                    match code {
                        // Gizmos de manipulation d'objet (W/E/R) : réservés à l'éditeur — en
                        // Play, W est aussi la touche d'avance (cf. `is_move_key` plus bas) ;
                        // sans cette garde, avancer repasserait silencieusement `gizmo_mode`
                        // à Translate et désactiverait la garde anti-rattrapage de la caméra
                        // de suivi sur l'outil Main/Orbite/Loupe (cf. `advance_play`).
                        // …et gardés aussi pendant la caméra en vol (clic droit
                        // tenu, `fly_look`) : W avance, E monte, Q descend — ils ne
                        // doivent pas changer d'outil en passant.
                        KeyCode::KeyW if !self.state.playing && !self.state.fly_look => {
                            self.state.set_gizmo_mode(GizmoMode::Translate)
                        }
                        KeyCode::KeyE if !self.state.playing && !self.state.fly_look => {
                            self.state.set_gizmo_mode(GizmoMode::Rotate)
                        }
                        KeyCode::KeyR if !cmd && !self.state.playing && !self.state.fly_look => {
                            self.state.set_gizmo_mode(GizmoMode::Scale)
                        }
                        // Plateformer 2D en jeu : R = rejouer le niveau (même séquence
                        // qu'une mort, comptée comme telle — Level Devil aussi).
                        KeyCode::KeyR
                            if !cmd
                                && self.state.playing
                                && self.state.scene.platformer.is_some() =>
                        {
                            self.state.restart_level();
                        }
                        // Outils de navigation caméra (Main/Orbite/Loupe) : utiles en Play
                        // comme en éditeur, donc jamais gardés par `!self.state.playing`.
                        // Gardés hors mode Player (roadmap post-audit UX 2026-09-04,
                        // 2.7) : dans un build joueur, F recadrait la caméra en plein
                        // combat et Q/T/Y changeaient d'outil d'éditeur sans le dire.
                        KeyCode::KeyQ if !cmd && !self.state.player && !self.state.fly_look => {
                            self.state.set_gizmo_mode(GizmoMode::Pan)
                        }
                        // Cmd+Q : même chemin que Fichier › Quitter et la croix de
                        // la fenêtre — confirmation s'il y a des modifications non
                        // enregistrées (roadmap post-audit UX v2 2026-09-04, 4.3).
                        // Sur macOS, le menu par défaut de winit (« Quit », Cmd+Q →
                        // `terminate:`) est désactivé dans `run()` pour que la
                        // touche arrive ici au lieu de tuer l'application.
                        KeyCode::KeyQ if cmd => self.state.request_quit(),
                        // Cmd+P : Play / Stop, comme les boutons ▶ / ⏹ de la barre
                        // d'outils (mêmes champs, cf. `editor::toolbar`).
                        KeyCode::KeyP if cmd && !self.state.player => {
                            self.state.playing = !self.state.playing;
                            self.state.paused = false;
                        }
                        KeyCode::KeyT if !cmd && !self.state.player => {
                            self.state.set_gizmo_mode(GizmoMode::Orbit)
                        }
                        KeyCode::KeyY if !cmd && !self.state.player => {
                            self.state.set_gizmo_mode(GizmoMode::Zoom)
                        }
                        KeyCode::KeyF if !cmd && !self.state.player => self.state.frame_selected(),
                        // Caméra libre (« vol libre »/noclip) de l'éditeur : voir
                        // partout sur la carte hors Play, cf. `AppState::toggle_fly_cam`.
                        // …sauf pendant un Play d'une scène à kit de capacités,
                        // où G est le jet de griffe (touche tenue, cf.
                        // `recompute_action_buttons`) : basculer la caméra libre
                        // à chaque coup rendrait la scène injouable en test.
                        KeyCode::KeyG
                            if !cmd
                                && !self.state.player
                                && !(self.state.playing && self.state.scene.ability_bar) =>
                        {
                            self.state.toggle_fly_cam()
                        }
                        // Raccourcis d'édition : jamais en mode Player (roadmap
                        // post-audit UX v2 2026-09-04, 1.8) — depuis la pause, un
                        // joueur pouvait dupliquer ou supprimer un objet.
                        KeyCode::KeyZ if cmd && st.shift_key() && !self.state.player => {
                            self.state.redo()
                        }
                        KeyCode::KeyZ if cmd && !self.state.player => self.state.undo(),
                        KeyCode::KeyD if cmd && !self.state.player => {
                            self.state.duplicate_selected()
                        }
                        KeyCode::KeyC if cmd && !self.state.player => self.state.copy_selected(),
                        KeyCode::KeyV if cmd && !self.state.player => self.state.paste(),
                        KeyCode::KeyX if cmd && !self.state.player => self.state.cut_selected(),
                        KeyCode::KeyA if cmd && !self.state.player => self.state.select_all(),
                        // Raccourcis de fichier (roadmap post-audit UX 2026-09-04,
                        // 1.1) : absents jusque-là, Enregistrer/Ouvrir/Nouveau
                        // passaient obligatoirement par le menu. Hors mode player
                        // (rien à enregistrer, pas de projet).
                        KeyCode::KeyS if cmd && st.shift_key() && !self.state.player => {
                            self.state.pending_shortcut = Some(crate::app::EditorShortcut::SaveAs)
                        }
                        // …et pas pendant Play (roadmap v2 1.8) : enregistrer
                        // écrasait la scène du projet avec l'état simulé — le
                        // bouton 💾 de la barre d'outils est grisé de même.
                        KeyCode::KeyS if cmd && !self.state.player && !self.state.playing => {
                            self.state.save()
                        }
                        KeyCode::KeyO if cmd && !self.state.player => {
                            self.state.pending_shortcut = Some(crate::app::EditorShortcut::Open)
                        }
                        KeyCode::KeyN if cmd && !self.state.player => {
                            self.state.pending_shortcut =
                                Some(crate::app::EditorShortcut::NewProject)
                        }
                        KeyCode::Backspace | KeyCode::Delete if !self.state.player => {
                            self.state.delete_selected()
                        }
                        // Sélection directe de l'arme à distance (cf.
                        // `app::fireball::RANGED_WEAPONS`) — le pendant tactile
                        // est le bouton « Arme », qui cycle. Désactivé dans les
                        // scènes à kit de capacités (`Scene::ability_bar`,
                        // 14 septembre 2026) : 1/2/3 y pilotent mêlée/bouclier/
                        // sort au lieu de changer d'arme.
                        KeyCode::Digit1 if !cmd && !self.state.scene.ability_bar => {
                            self.state.select_weapon(0)
                        }
                        KeyCode::Digit2 if !cmd && !self.state.scene.ability_bar => {
                            self.state.select_weapon(1)
                        }
                        KeyCode::Digit3 if !cmd && !self.state.scene.ability_bar => {
                            self.state.select_weapon(2)
                        }
                        // Son coupé/rétabli (roadmap post-audit UX v2 2026-09-04,
                        // 5.5) — `M` est la carte, `0` était libre.
                        KeyCode::Digit0 if !cmd && (self.state.player || self.state.playing) => {
                            if let Some(muted) =
                                self.renderer.as_mut().and_then(|r| r.toggle_mute())
                            {
                                self.state.set_muted(muted);
                            }
                        }
                        // Menu pause (Phase J de `sprintreflecion.md`) : sans effet
                        // hors Play (garde dans `toggle_pause`).
                        c if c == self.state.keys.pause => self.state.toggle_pause(),
                        // Vaincu : la touche de saut passe à l'allié suivant en
                        // caméra spectateur (roadmap post-audit UX 2026-09-04, 5.6).
                        c if c == self.state.keys.jump && self.state.is_locally_defeated() => {
                            self.state.cycle_spectate();
                        }
                        // Aide en jeu (roadmap post-audit UX 2026-09-04, 5.5) ;
                        // hors Play, la fenêtre « Raccourcis clavier » de l'éditeur
                        // (roadmap v2 4.3 — F1 y restait sans effet).
                        KeyCode::F1 => {
                            let in_game = self.state.playing || self.state.player;
                            if let Some(r) = self.renderer.as_mut() {
                                if in_game {
                                    r.toggle_help();
                                } else {
                                    r.toggle_shortcuts();
                                }
                            }
                        }
                        // Carte plein écran (joueur/alliés/monstres), cf.
                        // `Editor::toggle_player_map`/`player_map_overlay` — mode
                        // Player, mais aussi Play testé depuis l'éditeur
                        // (`self.state.playing`, cf. `build_ui`) : sans ce second
                        // cas, tester la carte nécessitait un vrai build joueur,
                        // impossible à vérifier depuis l'éditeur desktop.
                        c if c == self.state.keys.map
                            && (self.state.player || self.state.playing) =>
                        {
                            if let Some(r) = self.renderer.as_mut() {
                                r.toggle_player_map();
                            }
                        }
                        _ => {}
                    }
                }
                // Contrôles « ordinateur » : flèches / WASD = déplacement, Espace = saut.
                if let PhysicalKey::Code(code) = key_event.physical_key {
                    let pressed = key_event.state == ElementState::Pressed;
                    // HerRoad : touches de conduite suivies à part, résolues avec la manette.
                    if self.state.race.is_some() && is_race_key(code) {
                        if pressed {
                            self.race_keys.insert(code);
                        } else {
                            self.race_keys.remove(&code);
                        }
                        self.update_race_input();
                    }
                    let is_move_key = matches!(
                        code,
                        KeyCode::ArrowLeft
                            | KeyCode::ArrowRight
                            | KeyCode::ArrowUp
                            | KeyCode::ArrowDown
                            | KeyCode::KeyA
                            | KeyCode::KeyD
                            | KeyCode::KeyW
                            | KeyCode::KeyS
                    );
                    if is_move_key {
                        if pressed {
                            self.keys_held.insert(code);
                        } else {
                            self.keys_held.remove(&code);
                        }
                    }
                    // Espace/J/K/H/C : tenus dans un ensemble séparé (plutôt qu'assignés
                    // directement à `inp.jump`/etc.) pour pouvoir les combiner avec la
                    // manette (cf. `recompute_action_buttons`) sans que l'une des deux
                    // sources n'écrase l'état de l'autre au relâchement. C ne sert qu'à
                    // descendre en caméra libre (`fly_vertical`), sans binding manette.
                    // Touches d'action remappables (`AppState::keys`, roadmap
                    // post-audit UX 2026-09-04, 5.3) ; Espace/C restent aussi
                    // l'élévation de la caméra libre.
                    // E/Q : élévation de la caméra en vol au clic droit (`fly_look`,
                    // convention Unity) — tenues dans le même ensemble, lues par
                    // `recompute_action_buttons` seulement pendant le vol.
                    let is_action_key = self
                        .state
                        .keys
                        .is_held_action_with_ability_bar(code, self.state.scene.ability_bar)
                        || matches!(
                            code,
                            KeyCode::Space | KeyCode::KeyC | KeyCode::KeyE | KeyCode::KeyQ
                        );
                    if is_action_key && self.state.fly_look {
                        self.state.fly_boost = self.modifiers.state().shift_key();
                    }
                    if is_action_key {
                        if pressed {
                            self.action_keys_held.insert(code);
                        } else {
                            self.action_keys_held.remove(&code);
                        }
                        self.recompute_action_buttons();
                    }
                    if is_move_key {
                        // Recalcule les axes à partir de **toutes** les touches
                        // actuellement tenues (cf. `axis_from_held`) : sans ça,
                        // relâcher une touche opposée à une autre encore enfoncée
                        // remettait l'axe à 0 au lieu de revenir à la direction
                        // encore tenue.
                        let held = &self.keys_held;
                        let arrow_left = held.contains(&KeyCode::ArrowLeft);
                        let arrow_right = held.contains(&KeyCode::ArrowRight);
                        let arrow_up = held.contains(&KeyCode::ArrowUp);
                        let arrow_down = held.contains(&KeyCode::ArrowDown);
                        let a = held.contains(&KeyCode::KeyA);
                        let d = held.contains(&KeyCode::KeyD);
                        let w = held.contains(&KeyCode::KeyW);
                        let s = held.contains(&KeyCode::KeyS);

                        let coop = self.state.scene.platformer.is_some_and(|p| p.coop);
                        if coop {
                            // Coop (plateformer 2D à deux) : flèches = joueur 1,
                            // WASD = joueur 2 (W saute, comme Haut pour le joueur 1).
                            let inp = &mut self.state.input_state;
                            inp.key_move.0 = axis_from_held(arrow_left, arrow_right);
                            inp.key_move.1 = axis_from_held(arrow_down, arrow_up);
                            let inp2 = &mut self.state.input_state2;
                            inp2.key_move.0 = axis_from_held(a, d);
                            inp2.key_move.1 = axis_from_held(s, w);
                        } else {
                            // Flèches et WASD : même déplacement, relatif à la caméra
                            // (cf. `camera_relative_move`) — style « action moderne » :
                            // l'intention de déplacement est cumulée depuis les deux jeux
                            // de touches, puis `AppState::advance_play` fait tourner le
                            // personnage tout seul vers la direction résultante
                            // (`rotate_towards_smooth`), sans rotation manuelle séparée.
                            let inp = &mut self.state.input_state;
                            inp.key_move.0 =
                                axis_from_held(arrow_left, arrow_right) + axis_from_held(a, d);
                            inp.key_move.1 =
                                axis_from_held(arrow_down, arrow_up) + axis_from_held(s, w);
                        }
                        let inp = &mut self.state.input_state;
                        // Les flèches alimentent aussi le gyroscope simulé (objets
                        // gyro_control) — WASD n'y touche pas (comportement inchangé).
                        inp.tilt.0 = axis_from_held(arrow_left, arrow_right);
                        inp.tilt.1 = axis_from_held(arrow_down, arrow_up);
                    }
                }
            }
            _ => {}
        }
    }

    /// Ré-arme le rendu (indispensable sur iOS) et ajuste la cadence : plein régime
    /// (`Poll`) en Play ou pendant une interaction, throttle léger au repos pour
    /// économiser CPU/batterie sur desktop tout en restant réactif aux entrées
    /// et aux chargements asynchrones.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        #[cfg(target_arch = "wasm32")]
        self.adopt_pending_renderer();
        // Pose corporelle poussée par la page web (`set_pose_landmarks`) depuis
        // le dernier tour : appliquée ici, sur le seul thread qui détient `AppState`.
        #[cfg(target_arch = "wasm32")]
        if let Some(flat) = take_pending_pose() {
            self.state.set_pose(&flat);
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(flat) = take_pending_hands() {
            self.state.set_hands(&flat);
        }
        // Idem pour ce que la page hôte a poussé (événements HUD, variables,
        // visibilité du HUD) — PhysioTech.ch.
        #[cfg(target_arch = "wasm32")]
        apply_pending_host_requests(&mut self.state);
        self.poll_gamepad();
        #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
        self.poll_asset_hot_reload();
        // Autosave (Sprint 6) : no-op la plupart des tours de boucle
        // (`scene_dirty` faux, ou intervalle pas écoulé) — se contente de
        // résoudre `app_data_dir()` à None là où il n'y en a pas (wasm32).
        self.state.maybe_autosave();
        // Pont de pilotage : traite les requêtes externes sur ce thread, seul
        // détenteur légitime de `AppState`/`Renderer` — même modèle de drainage
        // que `poll_gamepad`/`poll_asset_hot_reload`.
        #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
        if let Some(p) = self.pilot.as_ref() {
            // Fenêtre occultée/masquée : macOS supprime les redraws, donc
            // `render()` — qui porte normalement `advance_play` — ne tourne
            // plus, et la simulation, les chargements asynchrones et le réseau
            // gèlent alors que le pont répond toujours (constaté à l'audit du
            // 19 juillet 2026 : `move` sans effet, `scene load` jamais
            // appliqué, appli derrière le terminal). Quand le rendu est resté
            // muet plus de 100 ms, on fait avancer le jeu d'ici — **avant** le
            // drainage, pour que les réponses reflètent l'état frais (imports
            // appliqués, temps intégré sous les entrées encore tenues).
            // `advance_play` est à accumulateur de pas fixes sur temps réel :
            // l'appeler depuis un second site ne double jamais la simulation,
            // ça partage le même budget de temps écoulé. Note : l'App Nap
            // étrangle aussi les timers du process — le temps réel reste donc
            // saccadé fenêtre masquée ; les gestes `move`/`step` du pont
            // avancent en temps *simulé* (`advance_steps`) précisément pour
            // rester déterministes dans cet état.
            let render_stalled = self
                .last_render
                .is_none_or(|t| t.elapsed() > std::time::Duration::from_millis(100));
            if render_stalled {
                self.state.advance_play();
            }
            p.poll(&mut self.state, self.renderer.as_mut());
        }
        // Souris capturée selon l'état du jeu (roadmap v2 5.6) ; doigts lâchés
        // dès que la partie n'est plus en cours (pause, accueil — 5.1).
        self.update_cursor_grab();
        if !self.state.playing || self.state.paused || self.state.welcome_pending {
            self.release_player_touches();
        }
        if let Some(renderer) = &self.renderer
            && let Some(window) = &renderer.window
        {
            window.request_redraw();
        }
        if self.state.is_active() {
            event_loop.set_control_flow(ControlFlow::Poll);
        } else {
            event_loop.set_control_flow(ControlFlow::wait_duration(
                std::time::Duration::from_millis(60),
            ));
        }
    }
}

/// Marges sûres système en pixels physiques (cf. `App::refresh_safe_insets`),
/// `None` là où la plateforme n'en expose pas.
#[cfg_attr(
    not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")),
    allow(unused_variables)
)]
fn platform_safe_insets(
    window: &Window,
    #[cfg(target_os = "android")] android_app: Option<
        &winit::platform::android::activity::AndroidApp,
    >,
) -> Option<[f32; 4]> {
    #[cfg(target_os = "ios")]
    {
        let scale = window.scale_factor() as f32;
        let mtm = objc2_foundation::MainThreadMarker::new()?;
        let app = objc2_ui_kit::UIApplication::sharedApplication(mtm);
        // `keyWindow` est déprécié pour les apps multi-scènes ; celle-ci n'a
        // qu'une fenêtre (winit), c'est bien la sienne.
        // SAFETY : UIKit sur le thread principal (`MainThreadMarker`), la
        // fenêtre clé est retenue le temps de lire ses insets.
        #[allow(deprecated)]
        let key = unsafe { app.keyWindow() }?;
        let i = key.safeAreaInsets();
        Some([i.top, i.right, i.bottom, i.left].map(|v| (v as f32 * scale).max(0.0)))
    }
    #[cfg(target_os = "android")]
    {
        let r = android_app?.content_rect();
        let size = window.inner_size();
        let (w, h) = (size.width as i32, size.height as i32);
        if r.right <= r.left || r.bottom <= r.top || w <= 0 || h <= 0 {
            return None;
        }
        Some([r.top, w - r.right, h - r.bottom, r.left].map(|v| v.max(0) as f32))
    }
    #[cfg(target_arch = "wasm32")]
    {
        web_safe_insets(window.scale_factor() as f32)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
    {
        None
    }
}

/// `env(safe-area-inset-*)` (roadmap post-audit UX v2 2026-09-04, 5.4) : un
/// `<div>` sonde invisible reçoit les quatre valeurs en `padding`, lues par
/// `getComputedStyle` (en px CSS → × `scale` pour des pixels physiques), puis
/// retiré. `None` si la page n'a pas de `<body>` ou refuse la sonde ; `0`
/// partout sans `viewport-fit=cover` dans la balise viewport (comportement
/// du navigateur, pas une erreur).
#[cfg(target_arch = "wasm32")]
fn web_safe_insets(scale: f32) -> Option<[f32; 4]> {
    const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
    let window = web_sys::window()?;
    let document = window.document()?;
    let body = document.body()?;
    let probe: web_sys::HtmlElement = document.create_element("div").ok()?.dyn_into().ok()?;
    let style = probe.style();
    style.set_property("position", "fixed").ok()?;
    style.set_property("visibility", "hidden").ok()?;
    style.set_property("pointer-events", "none").ok()?;
    for side in SIDES {
        style
            .set_property(
                &format!("padding-{side}"),
                &format!("env(safe-area-inset-{side}, 0px)"),
            )
            .ok()?;
    }
    body.append_child(&probe).ok()?;
    let computed = window.get_computed_style(&probe).ok().flatten();
    let mut out = [0.0f32; 4];
    if let Some(c) = computed {
        for (slot, side) in out.iter_mut().zip(SIDES) {
            let v = c
                .get_property_value(&format!("padding-{side}"))
                .unwrap_or_default();
            *slot = v
                .trim()
                .trim_end_matches("px")
                .parse::<f32>()
                .unwrap_or(0.0)
                .max(0.0)
                * scale;
        }
    }
    if let Err(e) = body.remove_child(&probe) {
        log::debug!("Sonde safe-area non retirée : {e:?}");
    }
    Some(out)
}

/// Démarre la surveillance du dossier d'assets de projet (Sprint 111), créé au
/// besoin (comme `assets::write_user_bytes_at` le fait déjà pour `user://`) — sans
/// ça, un poste qui n'a encore rien importé n'aurait pas de dossier à surveiller et
/// le hot-reload resterait inactif jusqu'au premier import suivi d'un redémarrage.
/// `None` si `$HOME` est indisponible (pas de dossier possible) ou si le backend de
/// surveillance de l'OS ne démarre pas (dégrade en silence, comme `poll_gamepad`
/// pour une manette absente — l'édition manuelle du fichier JSON de scène reste le
/// filet de secours dans les deux cas).
#[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
fn start_asset_watch() -> Option<(
    notify::RecommendedWatcher,
    std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
)> {
    use notify::Watcher;
    let dir = crate::assets::assets_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = notify::recommended_watcher(tx).ok()?;
    watcher
        .watch(&dir, notify::RecursiveMode::NonRecursive)
        .ok()?;
    Some((watcher, rx))
}

/// Icône de fenêtre/dock, embarquée dans le binaire (PNG 64×64 décodé au lancement).
fn load_window_icon() -> Option<winit::window::Icon> {
    const PNG: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/icon/icon_64.png"
    ));
    let img = image::load_from_memory(PNG).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
}

fn make_app(player: bool) -> App {
    let mut app = App::default();
    if player {
        app.state.player = true;
        app.state.playing = true;
        // En mode Player on joue le jeu exporté (scène embarquée), pas la démo de l'éditeur.
        app.state.use_embedded_scene();
        // `--scene=<fichier.json>` (desktop) : jouer une scène de projet directement en
        // mode Player, sans passer par l'éditeur ni par un export — le geste « lancer
        // mon jeu » pendant le développement (ex. le plateformer 2D `ragequit`).
        #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
        if let Some(path) =
            std::env::args().find_map(|a| a.strip_prefix("--scene=").map(str::to_string))
        {
            match app.state.load_from_blocking(&path) {
                Ok(count) => log::info!("Scène jouée en mode Player : {path} ({count} objets)"),
                Err(e) => log::error!("--scene : {e} — scène embarquée à la place"),
            }
        }
        // `--level=N` (desktop) / `window.__rusteegear_start_level` (web) : démarrer
        // directement à ce niveau du plateformer 2D (sélecteur de mondes).
        #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
        {
            app.state.start_level = std::env::args().find_map(|a| {
                a.strip_prefix("--level=")
                    .and_then(|v| v.parse::<u32>().ok())
            });
        }
        // `--coop` (desktop) / `window.__rusteegear_coop` (web) : coop locale à deux
        // du plateformer 2D (`Platformer2D::coop`).
        #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
        if std::env::args().any(|a| a == "--coop")
            && let Some(pl) = app.state.scene.platformer.as_mut()
        {
            pl.coop = true;
            // Sans `--level`, le mode à deux démarre sur son monde dédié.
            if app.state.start_level.is_none() {
                app.state.start_level = pl.coop_level;
            }
        }
        #[cfg(target_arch = "wasm32")]
        if js_sys::Reflect::get(
            &js_sys::global(),
            &wasm_bindgen::JsValue::from_str("__rusteegear_coop"),
        )
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
            && let Some(pl) = app.state.scene.platformer.as_mut()
        {
            pl.coop = true;
        }
        #[cfg(target_arch = "wasm32")]
        {
            app.state.start_level = js_sys::Reflect::get(
                &js_sys::global(),
                &wasm_bindgen::JsValue::from_str("__rusteegear_start_level"),
            )
            .ok()
            .and_then(|v| v.as_f64())
            .map(|v| v.max(0.0) as u32);
            // `window.__rusteegear_touch = true` (page web sur écran tactile,
            // détecté par `navigator.maxTouchPoints`) : l'interface tactile est
            // dessinée dès le départ, sans attendre un premier doigt.
            if js_sys::Reflect::get(
                &js_sys::global(),
                &wasm_bindgen::JsValue::from_str("__rusteegear_touch"),
            )
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            {
                app.state.touch_seen = true;
            }
        }
        // Connexion automatique au serveur RusteeGear par défaut (VPS) : sans
        // ça, chaque test APK ↔ desktop demande de ressaisir l'adresse et un
        // pseudo à la main des deux côtés avant de pouvoir se voir bouger.
        // Reste un simple point de départ : la fenêtre/overlay Multijoueur
        // permet toujours de se déconnecter et pointer ailleurs.
        // `RUSTEEGEAR_OFFLINE=1` (desktop) désactive cette connexion : un player
        // sans réseau ne doit jamais dépendre du serveur pour être jouable —
        // pas de variable d'environnement sur wasm32, le web garde l'auto-connexion.
        #[cfg(not(target_arch = "wasm32"))]
        let offline = offline_requested(std::env::var("RUSTEEGEAR_OFFLINE").ok().as_deref());
        #[cfg(target_arch = "wasm32")]
        let offline = false;
        // Démo jouée directement en mode Player : `--demo=reeduc` (desktop) ou
        // `?scene=reeduc` (web, cf. `packaging/web/reeduc.html`) — la page web de
        // rééducation charge le moteur générique et choisit sa scène par l'URL.
        #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
        let requested_demo = FORCED_DEMO.get().map(|d| d.to_string()).or_else(|| {
            std::env::args().find_map(|a| a.strip_prefix("--demo=").map(str::to_string))
        });
        #[cfg(target_arch = "wasm32")]
        let requested_demo = web_requested_scene();
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let requested_demo: Option<String> = None;
        // Une démo demandée force l'écran d'accueil à rester fermé (`solo`
        // plus bas) seulement si elle n'a structurellement rien à faire en
        // ligne (Rééducation — un exercice guidé en solo, pas un monde
        // partagé). La démo Rivière & cascade (14 septembre 2026) en sort :
        // c'est désormais un monde multijoueur à part entière (salon partagé
        // `net::protocol::RIVIERE_LOBBY`, cf. `app::multiplayer::WorldKind`),
        // elle suit donc le même écran « Jouer en ligne / seul » que le
        // hameau MMORPG — juste avec la vallée déjà chargée à la place du
        // hameau embarqué.
        let mut force_solo_demo = false;
        match requested_demo.as_deref() {
            Some("reeduc") | Some("reeducation") => {
                app.state.load_reeducation_demo();
                force_solo_demo = true;
                log::info!("Démo Rééducation jouée en mode Player.");
            }
            Some("herroad") => {
                app.state.load_herroad_demo();
                force_solo_demo = true;
                log::info!("HerRoad jouée en mode Player.");
            }
            Some("crowd") => {
                app.state.load_crowd_demo();
                force_solo_demo = true;
                log::info!("Crowd runner joué en mode Player.");
            }
            Some("riviere") | Some("cascade") | Some("water") => {
                app.state.load_riviere_demo();
                // Le serveur de production (`ws.loicberthod.ch`) a été
                // redéployé le 14 septembre 2026 avec `bin/server.rs::
                // Room::for_world` : un salon dont le code vaut `RIVIERE_LOBBY`
                // charge désormais la vallée, pas le hameau MMORPG — même
                // écran d'accueil « Jouer en ligne / seul » que le hameau,
                // web compris (cf. docs/RIVIERE_CASCADE.md, section Multijoueur,
                // vérifié bout-en-bout sur le vrai serveur avant ce déploiement).
                log::info!(
                    "Démo Rivière & cascade jouée en mode Player — écran d'accueil \
                     multijoueur (salon partagé « {} »), comme le hameau MMORPG.",
                    crate::net::protocol::RIVIERE_LOBBY
                );
            }
            Some(other) => {
                log::warn!("Démo inconnue « {other} » — scène embarquée à la place.");
            }
            None => {}
        }
        // Jeu solo (mode plateformer 2D, `Scene::platformer`, ou démo qui l'exige) :
        // pas de serveur, pas d'écran d'accueil « en ligne / seul » — la partie
        // démarre directement, sur toutes les cibles, web compris (où il n'y a pas
        // de variable d'environnement).
        let solo = app.state.scene.platformer.is_some() || force_solo_demo;
        if solo {
            log::info!("Jeu solo (plateformer 2D ou démo) : écran d'accueil et serveur ignorés.");
        } else if offline {
            log::info!("Mode hors-ligne (RUSTEEGEAR_OFFLINE) : pas de connexion au serveur.");
        } else {
            // Écran d'accueil (roadmap post-audit UX 2026-09-04, 2.1) : la
            // connexion au serveur par défaut n'est plus automatique — le joueur
            // choisit « Jouer en ligne » (pseudo, classe, salon) ou « Jouer
            // seul » dans l'overlay (`editor::windows::player_welcome_window`).
            log::info!(
                "Écran d'accueil : serveur par défaut {} (RUSTEEGEAR_OFFLINE=1 pour le sauter et jouer hors-ligne)",
                crate::app::network_client::DEFAULT_SERVER_URL
            );
            app.state.welcome_pending = true;
        }
    } else {
        // Dernier projet ouvert d'abord (roadmap post-audit UX 2026-09-04,
        // 1.7 — réglage `reopen_last_project`, projets récents de
        // `Settings`) : reprendre son travail sans repasser par le menu.
        #[cfg_attr(
            any(target_os = "ios", target_os = "android", target_arch = "wasm32"),
            allow(unused_mut)
        )]
        let mut reopened = false;
        #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
        {
            let settings = crate::app::settings::Settings::load();
            // Grille, aimantation, outil, vue de debug de la dernière session
            // (roadmap post-audit UX v2 2026-09-04, 6.4).
            app.state.apply_editor_view(&settings.editor_view);
            if settings.reopen_last_project
                && let Some(recent) = settings.existing_recent_projects().first()
            {
                let path = recent.path.clone();
                match app.state.open_project(std::path::Path::new(&path)) {
                    Ok(count) => {
                        log::info!(
                            "Projet « {} » rouvert ({count} objets) — {path}",
                            recent.name
                        );
                        reopened = true;
                    }
                    Err(e) => log::warn!(
                        "Dernier projet non rouvert ({path}) : {e} — scène de démonstration à la place"
                    ),
                }
            }
        }
        if !reopened {
            // Sinon, la scène de base du MMORPG (`assets/player_scene.json`,
            // embarquée — la même que jouent le site web et les builds Player),
            // pas la petite démo par défaut — derrière l'écran d'accueil de
            // l'éditeur (roadmap post-audit UX v2 2026-09-04, 3.1 : Premier
            // jeu / Nouveau projet / Récents / Découvrir le hameau), sur les
            // plateformes où projets et sélecteurs de fichiers existent.
            app.state.load_embedded_player_scene();
            #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
            {
                app.state.editor_welcome_pending = true;
            }
        }
        // `clear_history` évite qu'un Ctrl+Z juste après l'ouverture ramène la
        // scène vide interne.
        app.state.clear_history();
    }
    app
}

/// Interprète `RUSTEEGEAR_OFFLINE` (Phase A pré-test externe) : toute valeur
/// autre que absente ou `"0"` demande le mode hors-ligne. Fonction pure (la
/// variable est lue par l'appelant) pour rester testable sans muter
/// l'environnement du process, cf. `assets::override_assets_dir_for_test`
/// qui suit le même principe.
#[cfg(not(target_arch = "wasm32"))]
fn offline_requested(var: Option<&str>) -> bool {
    matches!(var, Some(v) if v != "0")
}

/// Interprète la demande de pont de pilotage : `--pilot` (port par défaut),
/// `--pilot=NNNN`, ou `RUSTEEGEAR_PILOT` (`1`/vide = port par défaut, un nombre =
/// ce port, `0` = désactivé). Fonction pure sur les arguments/variable passés,
/// même principe que `offline_requested`. Un port invalide retombe sur le port
/// par défaut plutôt que d'ignorer la demande en silence.
#[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
fn pilot_port_requested<I: Iterator<Item = String>>(args: I, env: Option<&str>) -> Option<u16> {
    for arg in args {
        if arg == "--pilot" {
            return Some(pilot::DEFAULT_PORT);
        }
        if let Some(port) = arg.strip_prefix("--pilot=") {
            return Some(port.parse().unwrap_or(pilot::DEFAULT_PORT));
        }
    }
    match env {
        None | Some("0") => None,
        Some("") | Some("1") => Some(pilot::DEFAULT_PORT),
        Some(v) => Some(v.parse().unwrap_or(pilot::DEFAULT_PORT)),
    }
}

/// Pseudo généré au hasard (« InvitéNNNN », quatre chiffres) pour l'écran
/// d'accueil du mode Player, tiré une fois puis persisté dans
/// `Settings::player_name` (roadmap post-audit UX v2 2026-09-04, 1.7). Basé
/// sur l'horloge plutôt qu'une dépendance `rand` (aucune n'existe dans le
/// projet pour ce besoin ponctuel) — les microsecondes brassées par un
/// multiplicateur, parce que `subsec_nanos() % 10000` ne donnait que des
/// multiples de 1000 sur macOS (« Invité7000 », « Invité0 » à l'audit).
pub(crate) fn guest_name() -> String {
    let micros = crate::time_compat::SystemTime::now()
        .duration_since(crate::time_compat::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0);
    format!("Invité{:04}", guest_digits(micros))
}

/// Quatre chiffres dérivés d'un horodatage (cf. `guest_name`) : brassage
/// multiplicatif (constante de Knuth) pour que deux lancements proches ne
/// partagent pas les mêmes chiffres de tête.
fn guest_digits(seed: u64) -> u64 {
    (seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) % 10000
}

/// Démo imposée par un binaire dédié (`herroad`) : lancée directement en mode Player, comme
/// `--player --demo=<nom>`.
#[cfg(not(target_arch = "wasm32"))]
static FORCED_DEMO: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Point d'entrée d'un jeu autonome : joue la démo `name` en plein Player (cf. `src/bin/herroad.rs`).
#[cfg(not(target_arch = "wasm32"))]
pub fn run_demo(name: &'static str) {
    let _ = FORCED_DEMO.set(name);
    run();
}

/// Point d'entrée desktop (et iOS via le bin).
#[cfg(not(target_arch = "wasm32"))]
pub fn run() {
    crate::log_buffer::install();
    crate::crash_log::install();
    // Bannière de démarrage (Phase A, sprint.19matin.md) : la première ligne
    // qu'un nouvel utilisateur lit doit nommer le produit et sa version — le
    // détail (GPU, scène) suit sur les lignes de log de chaque sous-système.
    log::info!("RusteeGear {}", env!("CARGO_PKG_VERSION"));
    // macOS : sans le menu par défaut de winit, dont l'entrée « Quit » (Cmd+Q)
    // appelle `terminate:` et tue l'application sans passer par la
    // confirmation « modifications non enregistrées » — Cmd+Q arrive alors au
    // clavier de `window_event` et suit `request_quit` (roadmap post-audit UX
    // v2 2026-09-04, 4.3). Les menus de l'application sont ceux d'egui.
    #[cfg(target_os = "macos")]
    let event_loop = {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        EventLoop::builder().with_default_menu(false).build()
    };
    #[cfg(not(target_os = "macos"))]
    let event_loop = EventLoop::new();
    let event_loop = match event_loop {
        Ok(el) => el,
        Err(e) => {
            log::error!("Création de la boucle d'événements impossible : {e}");
            return;
        }
    };
    event_loop.set_control_flow(ControlFlow::Poll);
    // iOS : écran maintenu allumé pendant la partie (roadmap post-audit UX
    // 2026-09-04, 2.6) — au stick tactile, le système ne voit pas d'activité
    // et éteignait l'écran en pleine manche.
    #[cfg(target_os = "ios")]
    if let Some(mtm) = objc2_foundation::MainThreadMarker::new() {
        // SAFETY : appel UIKit sur le thread principal (`MainThreadMarker`),
        // avant tout événement de la boucle.
        unsafe {
            objc2_ui_kit::UIApplication::sharedApplication(mtm).setIdleTimerDisabled(true);
        }
    }
    // Mobile = mode Player (plein écran, sans éditeur) ; desktop via --player ou
    // via la feature `player_build` (utilisée pour exporter un .app jouable).
    let player = std::env::args().any(|a| a == "--player")
        || FORCED_DEMO.get().is_some()
        || cfg!(target_os = "ios")
        || cfg!(feature = "player_build");
    let mut app = make_app(player);
    // Récupération après crash (Sprint 6) : un autosave plus récent que la
    // dernière sauvegarde manuelle connue signale un travail potentiellement
    // perdu (crash, `kill -9`) — proposé via une modale, jamais restauré en
    // silence. Le mode Player joue la scène embarquée, pas la scène éditée :
    // pas de notion de « travail non sauvegardé » à y récupérer.
    if !player {
        // Une autosave explicitement ignorée n'est pas reproposée (roadmap
        // post-audit UX v2 2026-09-04, 3.3) — une plus récente le sera.
        let settings = crate::app::settings::Settings::load();
        app.state.pending_autosave_recovery = app
            .state
            .detect_pending_autosave_recovery()
            .filter(|path| !settings.is_autosave_ignored(path));
    }
    // Pont de pilotage externe (opt-in explicite : éval Lua = exécution de code
    // arbitraire — jamais actif sans demande, et annoncé en clair dans les logs).
    // `run()` compile pour toute cible non-wasm32 (donc aussi iOS/Android), mais
    // le module `pilot` lui-même exclut en plus iOS/Android (`pub mod pilot`,
    // plus haut) — sans ce gate, `cargo build` pour ces cibles échoue avec
    // « cannot find module `pilot` » (régression découverte lors du Sprint 2,
    // audit du 19 juillet 2026 : cassait les cross-builds iOS/Android de la CI
    // et le job Android de la Release, tous silencieusement rouges depuis
    // l'introduction du pont).
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if let Some(port) = pilot_port_requested(
        std::env::args(),
        std::env::var("RUSTEEGEAR_PILOT").ok().as_deref(),
    ) {
        // Réveil immédiat de la boucle d'événements à chaque requête reçue : au
        // repos elle dort 60 ms entre deux tours (cf. `about_to_wait`) — sans ce
        // proxy, chaque commande pilot paierait cette latence.
        let proxy = event_loop.create_proxy();
        let waker: pilot::Waker = Box::new(move || {
            let _ = proxy.send_event(());
        });
        match pilot::PilotServer::start(port, Some(waker)) {
            Ok(server) => {
                log::info!(
                    "Pont de pilotage actif sur {} — jeton d'accès dans {} (lu automatiquement \
                     par le client `pilot`).",
                    server.local_addr,
                    pilot::token_path(server.local_addr.port()).display()
                );
                app.pilot = Some(server);
            }
            Err(e) => log::error!("{e}"),
        }
    }
    if let Err(e) = event_loop.run_app(&mut app) {
        log::error!("Boucle d'événements terminée sur erreur : {e}");
    }
}

/// Point d'entrée web (Sprint 114, défrichage) : appelé automatiquement au
/// chargement du module wasm (`#[wasm_bindgen(start)]`) depuis
/// `packaging/web/index.html`. Toujours en mode Player (pas de panneaux éditeur
/// egui dans le navigateur pour l'instant) ; `event_loop.run_app` bloquerait le
/// thread principal du navigateur (interdit), donc `spawn_app` plutôt que `run_app`
/// — l'App vit dans des callbacks web (`requestAnimationFrame` sous le capot),
/// jamais dans une boucle Rust bloquante comme sur desktop.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn run_web() {
    console_error_panic_hook::set_once();
    let _ = console_log::init_with_level(log::Level::Info);
    crate::crash_log::install();
    let event_loop = match EventLoop::new() {
        Ok(el) => el,
        Err(e) => {
            log::error!("Création de la boucle d'événements impossible : {e}");
            return;
        }
    };
    event_loop.set_control_flow(ControlFlow::Poll);
    let app = make_app(true);
    use winit::platform::web::EventLoopExtWebSys;
    event_loop.spawn_app(app);
}

/// Signale à la coquille web (`packaging/web/index.html`) que le moteur a
/// présenté sa première frame : `window.__rusteegear_ready = true`, sondé par
/// la page pour masquer le voile de chargement au bon moment plutôt qu'après
/// un délai fixe (roadmap post-audit UX v2 2026-09-04, 6.6). Silencieux si
/// l'objet global n'est pas accessible (page hôte inattendue).
#[cfg(target_arch = "wasm32")]
fn signal_web_ready() {
    let _ = js_sys::Reflect::set(
        &js_sys::global(),
        &wasm_bindgen::JsValue::from_str("__rusteegear_ready"),
        &wasm_bindgen::JsValue::TRUE,
    );
}

/// `window.__rusteegear_state` : chrono, morts, pause, position du joueur —
/// une chaîne clé=valeur, mise à jour à chaque frame présentée (diagnostic web).
#[cfg(target_arch = "wasm32")]
fn signal_web_state(state: &app::AppState) {
    let pos = state.player_position().unwrap_or_default();
    let text = format!(
        "time={:.2};deaths={};paused={};playing={};x={:.2};y={:.2};z={:.2};score={};ability_bar={};attack={};fire={};block={};dash={};won={};run_ms={};level={};cause={}",
        state.hud_timer().unwrap_or(0.0),
        state.deaths(),
        state.paused,
        state.playing,
        pos.x,
        pos.y,
        pos.z,
        state.score(),
        state.scene.ability_bar,
        state.input_state.attack,
        state.input_state.fire,
        state.input_state.block,
        state.input_state.dash,
        state.has_won(),
        (state.run_time() * 1000.0).round() as u64,
        state.platformer_level().unwrap_or(0),
        state.rage_death_cause().replace([';', '='], "_")
    );
    let _ = js_sys::Reflect::set(
        &js_sys::global(),
        &wasm_bindgen::JsValue::from_str("__rusteegear_state"),
        &wasm_bindgen::JsValue::from_str(&text),
    );
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    /// Dernière pose reçue de la page (`set_pose_landmarks`) et pas encore
    /// appliquée à `AppState` — consommée par `about_to_wait`. Une seule valeur :
    /// deux inférences entre deux tours de boucle, seule la dernière compte.
    static PENDING_POSE: std::cell::RefCell<Option<Vec<f32>>> = const { std::cell::RefCell::new(None) };
    /// Idem pour les mains (`set_hand_landmarks`).
    static PENDING_HANDS: std::cell::RefCell<Option<Vec<f32>>> = const { std::cell::RefCell::new(None) };
    /// Événements HUD poussés par la page hôte (`push_hud_event`), dans l'ordre.
    static PENDING_HUD_EVENTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Variables de script posées par la page hôte (`set_script_var`), dans l'ordre.
    static PENDING_SCRIPT_VARS: std::cell::RefCell<Vec<(String, f64)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Visibilité des widgets HUD demandée par la page (`set_hud_widgets_visible`).
    static PENDING_HUD_VISIBLE: std::cell::RefCell<Option<bool>> = const { std::cell::RefCell::new(None) };
}

/// Export appelé par la page hôte pour cliquer un bouton HUD sans widget : même
/// file que `AppState::push_hud_event` (lu au tick suivant via
/// `on_event("hud:<action>")`). PhysioTech.ch : `demarrer`, `pause`, `reprendre`,
/// `arreter`, `rythme`, `amplitude`, `avatar`.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn push_hud_event(action: &str) {
    PENDING_HUD_EVENTS.with(|p| p.borrow_mut().push(action.to_string()));
}

/// Export appelé par la page hôte pour poser une variable de script (`save.*`,
/// nombres seulement) — réglages d'un programme thérapeute (`rd_level`,
/// `rd_amp`, `rd_duration`, `rd_world`…), lus par le script au tick suivant.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn set_script_var(key: &str, value: f64) {
    PENDING_SCRIPT_VARS.with(|p| p.borrow_mut().push((key.to_string(), value)));
}

/// Export appelé par la page hôte qui dessine elle-même le HUD (à partir de
/// `window.__rusteegear_vars`) : `false` masque les widgets `Scene::hud_widgets`
/// du moteur, `true` les rétablit — cf. `Scene::hud_widgets_hidden`.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn set_hud_widgets_visible(visible: bool) {
    PENDING_HUD_VISIBLE.with(|p| *p.borrow_mut() = Some(visible));
}

/// Applique ce que la page hôte a poussé depuis le dernier tour de boucle
/// (événements HUD, variables de script, visibilité du HUD) — sur le seul
/// thread qui détient `AppState`.
#[cfg(target_arch = "wasm32")]
fn apply_pending_host_requests(state: &mut app::AppState) {
    let events = PENDING_HUD_EVENTS.with(|p| std::mem::take(&mut *p.borrow_mut()));
    for action in events {
        state.push_hud_event(&action);
    }
    let vars = PENDING_SCRIPT_VARS.with(|p| std::mem::take(&mut *p.borrow_mut()));
    for (key, value) in vars {
        state.set_script_var(&key, value);
    }
    if let Some(visible) = PENDING_HUD_VISIBLE.with(|p| p.borrow_mut().take()) {
        state.scene.hud_widgets_hidden = !visible;
    }
}

/// `window.__rusteegear_vars` : objet JS `{ ui_<clé>: nombre, … }` des variables
/// de script `ui_*` (cf. `AppState::ui_vars`), mis à jour à chaque frame
/// présentée — la page hôte y lit l'état du jeu (étape, score, chrono…).
#[cfg(target_arch = "wasm32")]
fn signal_web_vars(state: &app::AppState) {
    let obj = js_sys::Object::new();
    for (k, v) in state.ui_vars() {
        let _ = js_sys::Reflect::set(
            &obj,
            &wasm_bindgen::JsValue::from_str(k),
            &wasm_bindgen::JsValue::from_f64(v),
        );
    }
    let _ = js_sys::Reflect::set(
        &js_sys::global(),
        &wasm_bindgen::JsValue::from_str("__rusteegear_vars"),
        &obj,
    );
}

/// Export appelé par la page à chaque inférence du *Hand Landmarker* : `n × 64`
/// flottants (`côté`, puis 21 × `x, y, z` par main), tableau vide sans main —
/// cf. `app::pose::HandFrame::apply_flat`.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn set_hand_landmarks(data: &[f32]) {
    PENDING_HANDS.with(|p| *p.borrow_mut() = Some(data.to_vec()));
}

#[cfg(target_arch = "wasm32")]
fn take_pending_hands() -> Option<Vec<f32>> {
    PENDING_HANDS.with(|p| p.borrow_mut().take())
}

/// Export appelé par `packaging/web/reeduc.html` à chaque inférence MediaPipe :
/// `33 × 4` flottants (`x, y, z, visibility` par repère, ordre du modèle) ou un
/// tableau vide quand personne n'est détecté — cf. `app::pose::PoseFrame::apply_flat`.
/// Seulement mis en attente ici : `App` (et donc `AppState`) vit dans les callbacks
/// winit, inaccessible depuis un export libre.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn set_pose_landmarks(data: &[f32]) {
    PENDING_POSE.with(|p| *p.borrow_mut() = Some(data.to_vec()));
}

#[cfg(target_arch = "wasm32")]
fn take_pending_pose() -> Option<Vec<f32>> {
    PENDING_POSE.with(|p| p.borrow_mut().take())
}

/// Valeur du paramètre `scene` de l'URL de la page hôte (`?scene=reeduc`),
/// `None` sans paramètre ou hors navigateur.
#[cfg(target_arch = "wasm32")]
fn web_requested_scene() -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    scene_param(&search)
}

/// Extrait `scene=<valeur>` d'une chaîne de requête (`?a=1&scene=reeduc`) —
/// fonction pure, testée sans navigateur.
#[allow(dead_code)]
fn scene_param(search: &str) -> Option<String> {
    search
        .trim_start_matches('?')
        .split('&')
        .find_map(|kv| kv.strip_prefix("scene="))
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// Point d'entrée Android (appelé par android-activity via la NativeActivity).
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
// Feature `vr` : `xr::hello::run` prend la main et revient — la suite (winit) est
// alors du code mort voulu, compilé pour que l'APK VR reste un sur-ensemble.
#[cfg_attr(feature = "vr", allow(unreachable_code, unused_variables))]
pub extern "C" fn android_main(android_app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;

    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info),
    );

    // APK VR Meta Quest (feature `vr`, `packaging/build_quest.sh`) : session OpenXR
    // à la place de la fenêtre winit — phase 0 de la roadmap VR, cf. `xr::hello`.
    // Dossier de données posé avant : records (HerRoad, Ball) aussi en VR.
    #[cfg(feature = "vr")]
    {
        if let Some(path) = android_app.internal_data_path() {
            crate::assets::set_android_data_dir(path);
        }
        crate::xr::hello::run(android_app);
        return;
    }

    // Sauvegarde de partie : seule façon d'obtenir un dossier écrivable
    // garanti sur Android (`$HOME` n'existe pas) — posé une fois, avant tout accès à
    // `assets::user_dir()` (`AppState::save_game`/`load_game`, en cours de Play).
    match android_app.internal_data_path() {
        Some(path) => crate::assets::set_android_data_dir(path),
        None => log::error!(
            "Chemin de stockage interne Android indisponible : les sauvegardes de \
             partie ne fonctionneront pas cette session."
        ),
    }
    // Écran maintenu allumé pendant la partie (roadmap post-audit UX
    // 2026-09-04, 2.6) : un joueur au stick tactile ne « touche » pas
    // l'écran au sens du système — sans ce drapeau, le téléphone se mettait
    // en veille en pleine manche.
    {
        use winit::platform::android::activity::WindowManagerFlags;
        android_app.set_window_flags(
            WindowManagerFlags::KEEP_SCREEN_ON,
            WindowManagerFlags::empty(),
        );
    }
    // Après `set_android_data_dir` : le hook de crash écrit dans `user://`, qui en
    // dépend sur Android (cf. doc de `crash_log::install`).
    crate::crash_log::install();

    // `clone()` : la poignée reste lisible ensuite (`app.android_app`, marges
    // sûres) — c'est un `Arc`, la copie est gratuite.
    let event_loop = match EventLoop::builder()
        .with_android_app(android_app.clone())
        .build()
    {
        Ok(el) => el,
        Err(e) => {
            log::error!("Création de la boucle d'événements Android impossible : {e}");
            return;
        }
    };
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = make_app(true); // mobile = mode player
    // Marges sûres (roadmap v2 5.4) : `content_rect` se lit sur cette poignée.
    app.android_app = Some(android_app);
    if let Err(e) = event_loop.run_app(&mut app) {
        log::error!("Boucle d'événements Android terminée sur erreur : {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `?scene=reeduc` (page web de rééducation) : lecture tolérante de la chaîne
    /// de requête, `None` sans paramètre ou vide.
    #[test]
    fn scene_param_reads_the_scene_query_parameter() {
        assert_eq!(scene_param("?scene=reeduc").as_deref(), Some("reeduc"));
        assert_eq!(
            scene_param("?a=1&scene=reeduc&b=2").as_deref(),
            Some("reeduc")
        );
        assert_eq!(scene_param("scene=x").as_deref(), Some("x"));
        assert_eq!(scene_param("?scene="), None);
        assert_eq!(scene_param("?other=reeduc"), None);
        assert_eq!(scene_param(""), None);
    }

    /// Roadmap post-audit UX v2 2026-09-04, 1.7 : le pseudo invité a quatre
    /// chiffres (zéro-paddé) et deux horodatages voisins donnent des chiffres
    /// différents — pas seulement des multiples de 1000.
    #[test]
    fn guest_name_has_four_varied_digits() {
        let name = guest_name();
        assert!(name.starts_with("Invité"), "{name}");
        assert_eq!(name.chars().count(), "Invité".chars().count() + 4, "{name}");
        let digits: std::collections::HashSet<u64> = (0..50u64)
            .map(|i| guest_digits(1_700_000_000_000_000 + i))
            .collect();
        assert!(digits.len() > 40, "{digits:?}");
        assert!(digits.iter().any(|d| d % 1000 != 0), "{digits:?}");
    }

    #[test]
    fn the_editor_opens_directly_on_the_embedded_player_scene_with_a_clean_history() {
        let mut app = make_app(false);
        // « Feu communal » n'existe que dans la scène du jeu exporté
        // (`assets/player_scene.json`, le hameau fortifié) — ni dans la démo par
        // défaut ni dans `Scene::mmorpg_demo`.
        assert!(
            app.state
                .scene
                .objects
                .iter()
                .any(|o| o.name == "Feu communal"),
            "l'éditeur doit s'ouvrir sur la scène de base du MMORPG \
             (assets/player_scene.json), pas sur une démo"
        );
        // Ctrl+Z juste après l'ouverture ne doit PAS ramener la scène vide
        // interne : l'historique est vidé au démarrage (`clear_history`).
        let n = app.state.scene.objects.len();
        app.state.undo();
        assert_eq!(
            app.state.scene.objects.len(),
            n,
            "annuler au démarrage ne doit rien changer (historique vide)"
        );
    }

    #[test]
    fn first_launch_without_any_user_folder_still_opens_the_embedded_scene() {
        // Phase A (pré-test externe) : sur une machine vierge, `~/.motor3derust/`
        // n'existe pas encore — l'éditeur doit s'ouvrir quand même, sur la scène
        // embarquée, sans paniquer ni exiger un asset de projet. On redirige
        // `assets_dir()` vers un dossier qui N'EXISTE PAS (pas juste vide) :
        // c'est exactement l'état d'un premier lancement.
        let missing = std::env::temp_dir().join(format!(
            "rusteegear_first_launch_{}_{}",
            std::process::id(),
            line!()
        ));
        assert!(!missing.exists());
        let _guard = crate::assets::override_assets_dir_for_test(missing.clone());

        let app = make_app(false);
        assert!(
            !app.state.scene.objects.is_empty(),
            "premier lancement : la scène embarquée doit se charger sans dossier utilisateur"
        );
        // Le navigateur d'assets doit lister les assets embarqués (bundle://)
        // sans erreur, même sans dossier projet sur disque.
        for a in crate::assets::list_assets() {
            assert!(
                a.starts_with(crate::assets::SCHEME),
                "sans dossier projet, seuls les assets embarqués existent (reçu : {a})"
            );
        }
        // Et rien ne doit avoir créé le dossier en douce juste pour démarrer :
        // le premier lancement est en lecture seule tant qu'on n'importe rien.
        assert!(
            !missing.exists(),
            "démarrer ne doit pas écrire dans le dossier d'assets projet"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn offline_is_requested_by_any_value_except_absent_or_zero() {
        assert!(!offline_requested(None), "variable absente : en ligne");
        assert!(
            !offline_requested(Some("0")),
            "0 : en ligne (opt-out du opt-out)"
        );
        assert!(offline_requested(Some("1")));
        assert!(
            offline_requested(Some("true")),
            "toute autre valeur : hors-ligne"
        );
    }

    #[cfg(not(any(target_os = "ios", target_os = "android", target_arch = "wasm32")))]
    #[test]
    fn pilot_port_is_only_requested_explicitly_by_flag_or_env() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Cas normal : jamais actif sans demande explicite.
        assert_eq!(pilot_port_requested(args(&[]).into_iter(), None), None);
        assert_eq!(pilot_port_requested(args(&[]).into_iter(), Some("0")), None);
        // Flag CLI, avec ou sans port.
        assert_eq!(
            pilot_port_requested(args(&["--pilot"]).into_iter(), None),
            Some(pilot::DEFAULT_PORT)
        );
        assert_eq!(
            pilot_port_requested(args(&["--pilot=5000"]).into_iter(), None),
            Some(5000)
        );
        // Port invalide : la demande est honorée quand même, sur le port par défaut.
        assert_eq!(
            pilot_port_requested(args(&["--pilot=abc"]).into_iter(), None),
            Some(pilot::DEFAULT_PORT)
        );
        // Variable d'environnement.
        assert_eq!(
            pilot_port_requested(args(&[]).into_iter(), Some("1")),
            Some(pilot::DEFAULT_PORT)
        );
        assert_eq!(
            pilot_port_requested(args(&[]).into_iter(), Some("5001")),
            Some(5001)
        );
    }

    #[test]
    fn axis_from_held_is_neutral_when_neither_key_is_held() {
        assert_eq!(axis_from_held(false, false), 0.0);
    }

    #[test]
    fn axis_from_held_follows_the_single_held_key() {
        assert_eq!(axis_from_held(true, false), -1.0);
        assert_eq!(axis_from_held(false, true), 1.0);
    }

    #[test]
    fn axis_from_held_cancels_out_when_both_keys_are_held() {
        // Ex. A et D tenues ensemble : ni gauche ni droite, comme dans la
        // plupart des jeux (pas de préférence arbitraire pour l'une ou l'autre).
        assert_eq!(axis_from_held(true, true), 0.0);
    }

    #[test]
    fn axis_from_held_returns_to_the_remaining_key_after_releasing_the_other() {
        // Le bug corrigé : A tenue, D pressée puis relâchée — l'axe doit
        // revenir à -1 (A toujours tenue), pas retomber à 0.
        assert_eq!(axis_from_held(true, true), 0.0, "les deux tenues : neutre");
        assert_eq!(
            axis_from_held(true, false),
            -1.0,
            "D relâchée, A toujours tenue : doit revenir à gauche"
        );
    }
}
