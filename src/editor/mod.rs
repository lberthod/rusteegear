//! UI de l'éditeur basée sur egui : toolbar, hiérarchie, inspecteur.
//! Encapsule toute la plomberie egui-winit / egui-wgpu.

pub mod export;
mod file_dialogs;
mod hierarchy;
mod hud;
mod menus;
mod readiness;
pub mod toasts;
mod windows;

use egui::ViewportId;
use glam::{EulerRot, Quat};
use winit::window::Window;

use file_dialogs::{DialogTarget, FileDialogs};
use hierarchy::hierarchy_panel;
use hud::{
    HudImageCache, HudWidgetValues, RosterEntry, TopButtons, ability_bar, ally_down_banner,
    boss_health_bar, collectibles_hud, crosshair, damage_vignette, defeated_banner, health_bar,
    hud_preview_overlays, hud_widgets, item_inventory_panel, kills_hud, lose_banner,
    mobile_overlay, mobile_top_buttons, multiplayer_roster_panel, net_event_banner,
    net_status_pill, palier_banner, pause_menu, pause_veil, restart_button, roster_overlay,
    round_summary_banner, scene_has_ranged_weapon, touch_feedback, wave_hud, wave_start_banner,
    weapon_hud, weapon_inventory_panel, world_health_labels,
};
use menus::{menu_aide, menu_ajouter, menu_edition, menu_fichier, menu_outils};
use windows::{
    ai_scene_window, asset_browser_window, device_bezel, hud_preview_window, multiplayer_window,
    optimize_window, play_area_rect, player_corner_minimap, player_map_overlay, scripts_window,
    settings_window, tool_windows,
};

use crate::app::GizmoMode;
use crate::runtime::physics::PhysicsKind;
use crate::scene::{MeshKind, Scene, Transform, WaterKind, WaterSurface};

/// Lance `glbviewer` (`src/bin/glbviewer.rs`) comme processus séparé — sa
/// propre fenêtre wgpu/egui pour parcourir/prévisualiser `assets/models/`,
/// indépendante de celle de l'éditeur. Pas d'intégration multi-fenêtre dans la
/// boucle winit existante (`App` de `src/lib.rs` ne gère qu'une seule
/// surface/un seul `Renderer`) : un binaire à part reste la façon la plus
/// simple et la plus sûre d'offrir une « nouvelle fenêtre » de gestion des
/// `.glb` sans toucher au rendu principal. Cherche le binaire à côté de
/// l'exécutable courant : pas de section `[[bin]]` dans `Cargo.toml` (les
/// deux sont découverts depuis `src/bin/*.rs`), donc les deux atterrissent
/// dans le même dossier `target/{debug,release}/`.
/// Chemin d'un binaire compilé à côté de l'exécutable courant de l'éditeur :
/// pas de section `[[bin]]` dans `Cargo.toml` (tous découverts depuis
/// `src/bin/*.rs`), donc `glbviewer`/`server` atterrissent dans le même
/// dossier `target/{debug,release}/` que l'éditeur lui-même. `Err` nomme la
/// commande de build à lancer si le binaire n'existe pas encore.
fn sibling_binary_path(name: &str) -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("exécutable de l'éditeur introuvable : {e}"))?;
    let dir = exe
        .parent()
        .ok_or("dossier de l'exécutable de l'éditeur introuvable")?;
    sibling_binary_path_in(dir, name)
}

/// Logique de `sibling_binary_path`, à dossier explicite — testable sans
/// dépendre de l'emplacement réel de `target/{debug,release}/` (l'exécutable
/// d'un test vit dans `target/<profil>/deps/`, pas à côté des binaires
/// nommés exactement, cf. `tests/local_server.rs`).
fn sibling_binary_path_in(dir: &std::path::Path, name: &str) -> Result<std::path::PathBuf, String> {
    let bin_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let path = dir.join(bin_name);
    if !path.exists() {
        return Err(format!(
            "{} introuvable — compiler d'abord avec `cargo build --bin {name}`",
            path.display()
        ));
    }
    Ok(path)
}

/// Lance `glbviewer` (`src/bin/glbviewer.rs`) comme processus séparé — sa
/// propre fenêtre wgpu/egui pour parcourir/prévisualiser `assets/models/`,
/// indépendante de celle de l'éditeur. Pas d'intégration multi-fenêtre dans la
/// boucle winit existante (`App` de `src/lib.rs` ne gère qu'une seule
/// surface/un seul `Renderer`) : un binaire à part reste la façon la plus
/// simple et la plus sûre d'offrir une « nouvelle fenêtre » de gestion des
/// `.glb` sans toucher au rendu principal.
pub fn launch_glb_viewer() {
    let path = match sibling_binary_path("glbviewer") {
        Ok(p) => p,
        Err(e) => {
            log::error!("{e}");
            return;
        }
    };
    // `glbviewer` lit `assets/models/` en chemin relatif (cf. `MODELS_DIR` dans
    // src/bin/glbviewer.rs) : hérite du répertoire courant de l'éditeur sans le
    // changer explicitement, comme celui-ci hérite du sien au lancement.
    match std::process::Command::new(&path).spawn() {
        Ok(_) => log::info!("Gestionnaire GLB lancé ({})", path.display()),
        Err(e) => log::error!("Lancement de {} impossible : {e}", path.display()),
    }
}

/// Attend jusqu'à `timeout` qu'un port TCP local accepte des connexions,
/// avec de courtes pauses entre les essais (Sprint 7, 7.4) — utilisé après le
/// démarrage du serveur local pour ne tenter l'auto-connexion qu'une fois le
/// port réellement à l'écoute, plutôt que de lancer une connexion vouée à
/// l'échec dans le même souffle que le `spawn()`. Bloque le thread appelant :
/// acceptable ici, c'est une action utilisateur ponctuelle et bornée (≤ 2 s),
/// pas un chemin appelé chaque frame.
fn wait_for_tcp_port(addr: &str, timeout: std::time::Duration) -> bool {
    use std::net::ToSocketAddrs;
    let Ok(Some(socket_addr)) = addr.to_socket_addrs().map(|mut it| it.next()) else {
        return false;
    };
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if std::net::TcpStream::connect_timeout(&socket_addr, std::time::Duration::from_millis(200))
            .is_ok()
        {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

pub struct Editor {
    ctx: egui::Context,
    winit_state: egui_winit::State,
    renderer: egui_wgpu::Renderer,
    export: export::ExportPanel,
    /// Texte de filtre de la hiérarchie (recherche par nom).
    hier_filter: String,
    /// Nom saisi pour créer un nouveau groupe.
    hier_new_group: String,
    /// Renommage inline en cours : (index objet, texte en édition).
    hier_rename: Option<(usize, String)>,
    /// État des fenêtres flottantes (Aide + Outils).
    panels: Panels,
    /// Réglages utilisateur (clé API DeepSeek…), persistés sur disque.
    settings: crate::app::settings::Settings,
    /// Consigne en langage naturel pour la génération de script par IA.
    ai_prompt: String,
    /// Consigne pour la génération de scène entière par IA.
    ai_scene_prompt: String,
    /// Mode de génération de scène : remplacer (true) ou ajouter (false).
    ai_scene_replace: bool,
    /// Historique des consignes IA récentes (scène), pour ré-exécution rapide.
    ai_history: Vec<String>,
    /// Adresse du serveur multijoueur saisie dans la fenêtre Multijoueur.
    mp_server_url: String,
    /// Pseudo saisi dans la fenêtre Multijoueur.
    mp_name: String,
    /// Classe choisie dans la fenêtre Multijoueur avant de se connecter
    /// (Sprint 3, `sprint10audit.md`) — Assaut par défaut (zéro régression
    /// pour qui ne touche pas au sélecteur).
    mp_class: crate::app::multiplayer::PlayerClass,
    /// Email saisi dans la fenêtre Multijoueur (connexion Firebase).
    mp_email: String,
    /// Mot de passe saisi dans la fenêtre Multijoueur (connexion Firebase).
    mp_password: String,
    /// Code de salon de chat saisi dans la fenêtre Multijoueur.
    mp_lobby_code: String,
    /// Code de partie saisi dans la fenêtre Multijoueur (Sprint 20,
    /// `sprintreflecion.md`) — **distinct** de `mp_lobby_code` (le salon de
    /// chat Firebase) : ce champ isole les joueurs au niveau du salon de jeu
    /// réseau (`ClientMsg::Join::lobby`). Vide = `protocol::DEFAULT_LOBBY`
    /// (comportement inchangé pour qui ne le renseigne pas).
    mp_room_code: String,
    /// Mode de manche choisi dans la fenêtre Multijoueur avant de se
    /// connecter (Sprint 21, `sprintreflecion.md`) — Vagues par défaut (zéro
    /// régression pour qui ne touche pas au sélecteur). Seul le choix du
    /// **premier** joueur à rejoindre un salon vide fait foi côté serveur.
    mp_objective: crate::app::multiplayer::RoundObjective,
    /// Message en cours de saisie dans le chat de la fenêtre Multijoueur.
    mp_chat_input: String,
    /// Commande en cours de saisie dans la Console.
    console_input: String,
    /// Réglages du panneau « Aperçu HUD ».
    hud_preview: HudPreview,
    /// Texte saisi pour l'identifiant du prochain widget HUD créé (panneau
    /// « 🧩 Widgets HUD »).
    hud_widget_new_id: String,
    /// Textures des widgets HUD `Image`, mises en cache par chemin d'asset — cf.
    /// `hud::HudImageCache`.
    hud_image_cache: HudImageCache,
    /// Contenu du journal de crash (Sprint 113), lu **une fois** à la construction
    /// — `None` si `crash_log::read()` n'a rien trouvé. Mis à `None` par « Fermer »
    /// (`crash_log::clear` supprime aussi le fichier) : pas de re-lecture à chaque
    /// frame, le fichier ne change pas en cours de session (seul un panic l'écrit,
    /// et celui-ci termine le process avant que cette valeur ne compte à nouveau).
    crash_log_text: Option<String>,
    /// Dernier rafraîchissement automatique du chat de salon (Sprint F-12) —
    /// `None` tant qu'aucun n'a encore eu lieu cette session, pour forcer le
    /// tout premier dès que la fenêtre Multijoueur s'ouvre.
    mp_last_chat_refresh: Option<crate::time_compat::Instant>,
    /// Dernier rafraîchissement automatique de la présence en ligne + dernier
    /// heartbeat envoyé (Phase L Sprint 1, `sprint2audijeu0718.md`) — même
    /// politique que `mp_last_chat_refresh` ci-dessus.
    mp_last_presence_refresh: Option<crate::time_compat::Instant>,
    /// Dernier heartbeat de présence envoyé (Phase L Sprint 1, correction du
    /// 18 juillet 2026, `sprint2audijeu0718.md`) — **distinct** de
    /// `mp_last_presence_refresh` : le heartbeat doit tourner tant qu'un
    /// compte est connecté, que la fenêtre Multijoueur soit ouverte ou non
    /// (sinon un joueur qui la ferme en pleine partie disparaît de la liste
    /// des autres après `PRESENCE_TIMEOUT_MS`, alors qu'il joue toujours) ;
    /// le rafraîchissement de la liste, lui, reste inutile hors de cette
    /// fenêtre (personne ne la regarde).
    mp_last_presence_heartbeat: Option<crate::time_compat::Instant>,
    /// Processus du serveur local lancé depuis la fenêtre Multijoueur
    /// (Sprint 7) — `None` si aucun n'a été démarré cette session, ou après
    /// `stop_local_server`. Tué automatiquement à la fermeture de l'éditeur
    /// (cf. `impl Drop for Editor`) : jamais de processus orphelin.
    local_server: Option<std::process::Child>,
    /// Adresse (`127.0.0.1:PORT`) du serveur local démarré, pour l'affichage
    /// et le bouton « Copier l'adresse ». Cohérent avec `local_server` (posé
    /// ensemble, effacé ensemble).
    local_server_addr: Option<String>,
    /// Notifications non bloquantes (roadmap post-audit UX 2026-09-04, 1.2).
    toasts: toasts::Toasts,
    /// Changement de scène en attente de confirmation (cf. `SceneSwitch`).
    pub(crate) pending_switch: Option<SceneSwitch>,
    /// Dernier `net_status` vu par l'overlay joueur et bannière d'événement
    /// réseau en cours (texte, instant d'apparition) — roadmap post-audit UX
    /// 2026-09-04, 2.2.
    net_last_status: Option<String>,
    net_banner: Option<(String, crate::time_compat::Instant)>,
    /// « Recommencer la partie » du menu pause attend son second clic
    /// (roadmap post-audit UX v2 2026-09-04, 1.5) ; remis à faux dès que le
    /// menu se ferme.
    pause_restart_confirm: bool,
    /// Bouton tactile de saut tenu à la frame précédente (roadmap v2 1.9) :
    /// vaincu, un appui (front montant) passe à l'allié suivant, comme la
    /// touche de saut au clavier (`lib.rs`).
    jump_touch_was_held: bool,
    /// Sélecteurs de fichiers natifs en cours (asynchrones, roadmap post-audit
    /// UX v2 2026-09-04, 6.1) — relevés en tête de `run`.
    file_dialogs: FileDialogs,
    /// Dernière écriture de la disposition egui (fenêtres, panneaux) sur
    /// disque — cf. `save_layout` (roadmap 6.4).
    last_layout_save: crate::time_compat::Instant,
}

impl Drop for Editor {
    /// Sprint 7 : un serveur local oublié en arrière-plan après avoir fermé
    /// l'éditeur serait un processus fantôme qui garde le port occupé (et
    /// tourne pour rien) — `stop_local_server` tue et attend le process.
    /// La disposition des fenêtres est écrite une dernière fois (roadmap 6.4).
    fn drop(&mut self) {
        self.stop_local_server();
        self.save_layout();
    }
}

/// Intervalle entre deux écritures de la disposition egui pendant la session
/// (roadmap 6.4) — en plus de l'écriture à la fermeture, pour qu'un plantage
/// ou un `kill` ne perde pas une disposition soignée.
const LAYOUT_SAVE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// Intervalle minimal entre deux rafraîchissements automatiques du chat de
/// salon (Sprint F-12) : assez court pour rester réactif, assez long pour ne
/// pas spammer Firebase à chaque frame tant que la fenêtre Multijoueur reste
/// ouverte.
const AUTO_CHAT_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(4);

/// Intervalle minimal entre deux rafraîchissements automatiques de la
/// présence en ligne (Phase L Sprint 1) — même durée que le chat, pour la
/// même raison (réactivité vs. ne pas spammer Firebase).
const AUTO_PRESENCE_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(4);

/// Réglages du panneau « 👁 Aperçu HUD » : quels overlays de jeu (réticule,
/// inventaire, joueurs…) prévisualiser en mode Édition, sans passer par Play —
/// pour voir/positionner ces éléments sans lancer la simulation. État
/// purement éditeur (pas persisté dans la scène, contrairement à `Controller`
/// ou `MobileControls`) : c'est une bascule d'aperçu, pas une config de jeu.
/// Quand connecté en Play, le tableau des joueurs affiche déjà les vrais
/// joueurs — l'aperçu ici sert juste à voir la fenêtre en Édition, avec des
/// données d'exemple.
#[derive(Default)]
struct HudPreview {
    open: bool,
    crosshair: bool,
    weapon_inventory: bool,
    item_inventory: bool,
    weapon_hud: bool,
    kills: bool,
    roster: bool,
    /// 🖐 Repositionner : rend les overlays cochés glissables à la souris ;
    /// leur position est alors écrite dans `Scene::hud_layout`. Séparé de
    /// `open` pour ne pas activer le glisser par accident dès l'ouverture du
    /// panneau.
    reposition: bool,
}

/// Visibilité et état des fenêtres flottantes des menus « Aide » et « Outils ».
#[derive(Default)]
struct Panels {
    // Aide
    shortcuts: bool,
    diagnostic: bool,
    about: bool,
    // Outils
    console: bool,
    profiler: bool,
    /// Historique récent des FPS pour le graphe du profiler.
    fps_history: std::collections::VecDeque<f32>,
    readiness: bool,
    /// Résultats du dernier « APK Readiness Check » (vide tant qu'on n'a pas analysé).
    readiness_results: Vec<readiness::Check>,
    /// Dernière ligne du contrôle qualité cliquée `(ligne, rang de l'objet)` —
    /// un nouveau clic sur la même ligne passe à l'objet suivant (roadmap
    /// post-audit UX v2 2026-09-04, 6.3).
    readiness_cursor: Option<(usize, usize)>,
    /// Fenêtre « Paramètres » (clé API…).
    settings: bool,
    /// Fenêtre « Générer une scène (IA) ».
    ai_scene: bool,
    /// Fenêtre « Optimisation mobile ».
    optimize: bool,
    /// Fenêtre « Gestionnaire d'assets ».
    assets: bool,
    /// Fenêtre « Gestionnaire de scripts Lua ».
    scripts: bool,
    /// Fenêtre « Multijoueur » (connexion à un serveur RusteeGear).
    multiplayer: bool,
    /// HUD de jeu masqué (bascule Select à la manette, cf.
    /// `Editor::toggle_play_hud`) : cache les widgets de Play (vague, arme,
    /// frags, roster) pour une capture propre — le feedback vital (vignette de
    /// dégâts, barre de vie) reste affiché, on masque l'information, jamais
    /// l'alerte.
    hud_hidden: bool,
    /// Fenêtre « 🧩 Widgets HUD » (édition de `Scene::hud_widgets`).
    hud_widgets_editor: bool,
    /// Fenêtre « 📝 Script » (éditeur de script dédié, roadmap 5.2).
    script_editor: bool,
    /// Aide en jeu (F1 / bouton « ? », roadmap 5.5).
    help: bool,
    /// Panneau « 🎮 Manettes » du mode Player (bouton 🎮 en haut à droite).
    gamepads: bool,
    /// Menu contextuel de la vue 3D ouvert à cette position (roadmap 5.4).
    context_menu: Option<egui::Pos2>,
    /// Résumé (âge, nombre d'objets) de l'autosave proposé en restauration,
    /// calculé une fois par chemin (roadmap post-audit UX 2026-09-04, 1.8).
    autosave_summary: Option<(std::path::PathBuf, String)>,
    /// La restauration de l'autosave la plus récente a échoué : celle
    /// proposée maintenant est la précédente (roadmap post-audit UX v2
    /// 2026-09-04, 3.3) — la modale le dit plutôt que de refaire la même
    /// question sans explication.
    autosave_fallback: bool,
    /// Groupe dont la suppression attend confirmation (roadmap post-audit UX
    /// v2 2026-09-04, 3.7) — posé par la corbeille de la hiérarchie, lu par
    /// `windows::group_delete_confirm_popup`.
    group_pending_delete: Option<String>,
    /// « Fermer et supprimer » du journal de crash cliqué : confirmation
    /// avant d'effacer la seule trace du plantage (roadmap 3.7).
    crash_log_confirm_delete: bool,
    /// Opération d'optimisation destructive en attente de confirmation
    /// (bake lighting, limite de lumières — roadmap 3.7).
    optimize_pending: Option<OptimizeConfirm>,
    /// Échec d'ouverture ou de création de projet à montrer en modale
    /// (roadmap post-audit UX v2 2026-09-04, 3.8) — un toast de 5 s ne
    /// suffit pas pour un chemin et une piste de réparation.
    open_error: Option<String>,
    /// Fenêtre « 🩹 Journal de crash » (Sprint 113) — ouverte automatiquement au
    /// lancement si `crash_log::read()` a trouvé une trace, sinon accessible depuis
    /// le menu Aide. Écran **volontaire** : rien n'est envoyé nulle part depuis ici,
    /// juste consultation/copie/suppression locale (cf. doc de `crash_log`).
    crash_log: bool,
    /// Fenêtre « Nouveau projet » guidée (Sprint 113d, formulaire complet
    /// depuis le Sprint 4) : nom + emplacement + template génèrent un vrai
    /// projet sur disque plutôt que de partir directement d'une scène nue.
    new_project_wizard: bool,
    /// Champs du formulaire ci-dessus, persistés entre les frames tant que la
    /// fenêtre reste ouverte (Sprint 4).
    new_project_name: String,
    new_project_location: Option<std::path::PathBuf>,
    /// Fenêtre « Ajouter un objet » simplifiée (Sprint 113d) : cartes avec icône
    /// pour les actions les plus courantes du menu Ajouter, en avant-plan plutôt
    /// que dans un sous-menu.
    add_object_cards: bool,
    /// Complément prefabs (validation + portée) : nom de scène/projet tapé par
    /// l'utilisateur, partagé entre le bouton « Créer un prefab » de l'Inspecteur et
    /// la section « 📁 Prefabs de cette scène » du navigateur d'assets — vide =
    /// portée générale. Ce moteur n'a pas de notion de « projet » séparée d'une
    /// scène : un seul champ sert aux deux usages.
    prefab_scope_name: String,
    /// Message à afficher dans le popup de confirmation après un clic sur
    /// « Créer un prefab » (`Ok(nom)` ou `Err(message)`) — posé par l'appelant
    /// (`gfx::renderer`) une fois `UiActions::save_as_prefab` traité, lu et effacé
    /// par le popup lui-même au clic sur OK.
    prefab_feedback: Option<Result<String, String>>,
    /// Suppression de prefab en attente de confirmation (portée, nom affiché) —
    /// posé par le bouton 🗑 de la liste, lu par le popup de confirmation, jamais
    /// appliqué directement au clic (destructif : toujours un aller-retour de
    /// validation, cf. demande utilisateur).
    prefab_pending_delete: Option<(crate::assets::PrefabScope, String)>,
    /// Fenêtre « 🗺 Mini-carte » : vue de dessus (x/z) cliquable/zoomable du
    /// joueur, des alliés réseau et des créatures.
    minimap: bool,
    /// Zoom courant de la mini-carte (1 = cadrage sur les bornes du monde) ;
    /// `<= 0.0` (valeur par défaut de `Panels`) traité comme 1.0 à l'ouverture.
    minimap_zoom: f32,
    /// Décalage de panoramique de la mini-carte (unités monde x/z), déplacé au
    /// clic-glissé ou en double-cliquant un marqueur pour le recentrer.
    minimap_pan: [f32; 2],
    /// Carte plein écran du HUD joueur (`player_map_overlay`), ouverte/fermée
    /// à la touche `M` (cf. `Editor::toggle_player_map`) — distincte de
    /// `minimap`, qui ne concerne que la fenêtre flottante de l'éditeur.
    map_open: bool,
    /// Zoom courant de la carte plein écran joueur — même convention que
    /// `minimap_zoom` (`<= 0.0` traité comme 1.0), mais état séparé : les deux
    /// vues (mini-carte éditeur, carte plein écran joueur) ne partagent pas
    /// leur cadrage, un zoom sur l'une ne doit pas affecter l'autre.
    map_zoom: f32,
    /// Décalage de panoramique de la carte plein écran joueur (unités monde
    /// x/z), cf. `minimap_pan`.
    map_pan: [f32; 2],
}

/// Opération d'optimisation qui supprime des lumières, à confirmer avec le
/// compte exact (roadmap post-audit UX v2 2026-09-04, 3.7) — cf.
/// `windows::optimize_confirm_popup`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OptimizeConfirm {
    /// Figer `n` lumières ponctuelles en émission puis les supprimer.
    Bake { lights: usize },
    /// Ne garder que `keep` lumières sur `lights`.
    LimitLights { lights: usize, keep: usize },
}

/// Informations de diagnostic affichées dans le bandeau d'état (lecture seule).
pub struct StatusInfo<'a> {
    pub fps: f32,
    pub backend: &'a str,
    /// Une génération de script par IA est en cours.
    pub ai_busy: bool,
    /// La grille de référence est-elle affichée ?
    pub grid: bool,
    /// L'aimantation (snap) est-elle active ?
    pub snap: bool,
    /// Vue de debug active : Éclairé/Normales/Profondeur.
    pub debug_view: crate::app::DebugView,
    /// Durée (ms) de chaque passe GPU mesurée à la dernière frame profilée
    /// (Sprint 112, `Renderer::gpu_profiler_info`) — vide si le panneau Profiler
    /// n'a jamais été ouvert, ou si l'adaptateur ne supporte pas les timestamp
    /// queries (`Features::TIMESTAMP_QUERY_INSIDE_ENCODERS`).
    pub gpu_pass_timings_ms: &'a [(&'static str, f32)],
    /// Estimation du nombre de draw calls de la dernière frame — cf. doc de
    /// `Renderer::last_frame_draw_calls`.
    pub gpu_draw_calls: u32,
    /// Objets skinnés ignorés à la dernière frame faute de slot
    /// (`MAX_SKINNED_INSTANCES`) — cf. `Renderer::skinned_dropped_count`.
    /// Doit rester à 0 ; toute valeur > 0 est mise en évidence dans le Profiler.
    pub skinned_dropped: u32,
    /// Nom du projet ouvert (`AppState::current_project`), `None` en mode
    /// « scène seule » — affiché dans la barre d'état (roadmap post-audit UX
    /// 2026-09-04, 1.4 : jusque-là l'UI ne recevait qu'un booléen `has_project`).
    pub project_name: Option<&'a str>,
    /// Fichier visé par « Enregistrer » (`AppState::save_target`) — `None` :
    /// scène sans fichier, Cmd+S ouvre « Enregistrer sous… » (roadmap
    /// post-audit UX v2 2026-09-04, 3.2).
    pub save_target: Option<&'a str>,
    /// Nom de fichier proposé par « Enregistrer sous… »
    /// (`AppState::suggested_save_name`, roadmap 3.2).
    pub suggested_save_name: &'a str,
    /// Scène modifiée depuis la dernière sauvegarde (`AppState::scene_dirty`).
    pub scene_dirty: bool,
    /// Erreurs de script Lua par index d'objet (`AppState::script_errors`).
    pub script_errors: &'a std::collections::HashMap<usize, String>,
    /// Clic droit dans la vue 3D cette frame (`AppState::context_menu_request`).
    pub context_menu_request: bool,
    /// Piles d'historique et presse-papiers non vides (`AppState::has_undo`…) —
    /// grisent Annuler / Rétablir / Coller dans le menu Édition et la barre
    /// d'outils (roadmap post-audit UX v2 2026-09-04, 4.3).
    pub has_undo: bool,
    pub has_redo: bool,
    pub has_clipboard: bool,
    /// Tâche de fond en cours à afficher dans la barre d'état — « Ouverture de
    /// X… », « Duplication de X… », « Import de X… » (`AppState::busy_label`,
    /// roadmap post-audit UX v2 2026-09-04, 6.1/6.2). Ouverture/duplication
    /// grisent aussi les panneaux le temps de finir.
    pub busy: Option<String>,
    /// Secondes écoulées depuis la dernière sauvegarde automatique réussie
    /// (`AppState::autosave_age_secs`, roadmap 6.2) — affichée discrètement
    /// dans la barre d'état.
    pub autosave_age_secs: Option<u64>,
}

impl StatusInfo<'_> {
    /// La tâche de fond en cours va remplacer la scène (ouverture/duplication
    /// de projet) : les panneaux sont grisés le temps qu'elle finisse. Un
    /// import glTF ne bloque rien (il s'ajoute à la scène courante).
    pub fn busy_blocks_ui(&self) -> bool {
        self.busy
            .as_deref()
            .is_some_and(crate::app::AppState::busy_label_blocks_ui)
    }
}

/// Demande de création de projet posée par l'assistant « Nouveau projet »
/// (Sprint 4) — `name`/`location` viennent des champs du formulaire, `template`
/// du bouton cliqué.
#[derive(Clone, Debug)]
pub struct NewProjectRequest {
    pub name: String,
    pub location: std::path::PathBuf,
    pub template: crate::project::ProjectTemplate,
}

/// Démo embarquée à charger (menu Fichier › Démos) — cf. `SceneSwitch::Demo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoKind {
    Mobile,
    Gameplay,
    Controller,
    Tower,
    TempleRun,
    Components,
    /// Carillon à billes — instrument Lua `tube()` sur débuts de contact.
    Carillon,
    /// Crowd runner — portes +/×/−, horde et boss (à la Top Lords).
    Crowd,
    AiDuel,
    Mmorpg,
    Roguelike,
    Brawl,
    Boss,
    Escorte,
    Survie,
    /// Rééducation — mobilité guidée (portage de Mouvéo).
    Reeducation,
    /// Rivière & cascade — vitrine de rendu (eau animée, forêt, brume).
    Riviere,
}

/// Changement de scène demandé par l'UI (roadmap post-audit UX 2026-09-04,
/// 1.5). Toutes ces actions remplacent la scène courante : elles passent par
/// un point unique (`gfx::renderer::frame::perform_scene_switch`) qui, si la
/// scène est modifiée et non sauvegardée, les met en attente derrière la
/// modale Enregistrer / Continuer sans enregistrer / Annuler — avant, seuls
/// Quitter et Fermer le projet posaient la question ; Ouvrir, Nouveau projet
/// et les Démos écrasaient le travail en cours sans un mot.
#[derive(Clone, Debug)]
pub enum SceneSwitch {
    /// Chemin du manifeste ou du dossier racine d'un projet.
    OpenProject(String),
    CreateProject(NewProjectRequest),
    /// Scène JSON seule.
    LoadPath(String),
    /// Scène à l'emplacement par défaut (mobile/web, sans sélecteur).
    LoadDefault,
    NewScene,
    Demo(DemoKind),
}

impl SceneSwitch {
    /// Verbe affiché dans la modale de confirmation (« Enregistrer puis … »).
    pub fn label(&self) -> &'static str {
        match self {
            SceneSwitch::OpenProject(_) => "ouvrir le projet",
            SceneSwitch::CreateProject(_) => "créer le projet",
            SceneSwitch::LoadPath(_) | SceneSwitch::LoadDefault => "ouvrir la scène",
            SceneSwitch::NewScene => "vider la scène",
            SceneSwitch::Demo(_) => "charger la démo",
        }
    }
}

impl UiActions {
    /// Prélève le changement de scène demandé cette frame, s'il y en a un
    /// (un seul par frame : les entrées de menu ferment le menu) — cf.
    /// `SceneSwitch`. Les drapeaux correspondants sont consommés.
    pub fn take_scene_switch(&mut self) -> Option<SceneSwitch> {
        if let Some(p) = self.open_project_path.take() {
            return Some(SceneSwitch::OpenProject(p));
        }
        if let Some(req) = self.create_project.take() {
            return Some(SceneSwitch::CreateProject(req));
        }
        if let Some(p) = self.load_path.take() {
            return Some(SceneSwitch::LoadPath(p));
        }
        if std::mem::take(&mut self.load) {
            return Some(SceneSwitch::LoadDefault);
        }
        if std::mem::take(&mut self.new_scene) {
            return Some(SceneSwitch::NewScene);
        }
        let demos = [
            (&mut self.load_demo, DemoKind::Mobile),
            (&mut self.load_gameplay, DemoKind::Gameplay),
            (&mut self.load_controller, DemoKind::Controller),
            (&mut self.load_tower, DemoKind::Tower),
            (&mut self.load_temple_run, DemoKind::TempleRun),
            (&mut self.load_components_demo, DemoKind::Components),
            (&mut self.load_carillon, DemoKind::Carillon),
            (&mut self.load_crowd, DemoKind::Crowd),
            (&mut self.load_ai_duel, DemoKind::AiDuel),
            (&mut self.load_mmorpg, DemoKind::Mmorpg),
            (&mut self.load_roguelike, DemoKind::Roguelike),
            (&mut self.load_brawl, DemoKind::Brawl),
            (&mut self.load_boss, DemoKind::Boss),
            (&mut self.load_escorte, DemoKind::Escorte),
            (&mut self.load_survie, DemoKind::Survie),
            (&mut self.load_reeducation, DemoKind::Reeducation),
            (&mut self.load_riviere, DemoKind::Riviere),
        ];
        for (flag, kind) in demos {
            if std::mem::take(flag) {
                return Some(SceneSwitch::Demo(kind));
            }
        }
        None
    }
}

/// Actions demandées par l'UI durant une frame, à traiter par l'appelant.
#[derive(Default)]
pub struct UiActions {
    pub save: bool,
    pub load: bool,
    /// « Enregistrer sous » : chemin JSON choisi.
    pub save_path: Option<String>,
    /// « Ouvrir » : chemin JSON choisi.
    pub load_path: Option<String>,
    /// « Ouvrir » un projet (Sprint 3/4) : soit le chemin de son
    /// `project.rusteegear.json` (sélecteur générique « 📂 Ouvrir… »), soit
    /// directement son dossier racine (« 📂 Ouvrir un projet… », projets
    /// récents) — les deux formes sont distinguées à la consommation en
    /// comparant le nom de fichier à `project::MANIFEST_FILE`.
    pub open_project_path: Option<String>,
    /// Assistant « Nouveau projet » (Sprint 4) : demande de création complète
    /// (dossier + template + manifeste), posée par `windows::new_project_wizard_window`.
    pub create_project: Option<NewProjectRequest>,
    /// « Fermer le projet » (menu Fichier) — passe par `AppState::request_close_project`,
    /// qui gère lui-même la confirmation si `scene_dirty`.
    pub close_project: bool,
    pub close_project_save: bool,
    pub close_project_discard: bool,
    pub close_project_cancel: bool,
    /// « Dupliquer le projet » (menu Fichier, Sprint 4).
    pub duplicate_project: bool,
    /// « Révéler dans le Finder » (menu Fichier, macOS uniquement, Sprint 4).
    pub reveal_project_in_finder: bool,
    /// Réponses à la modale de récupération après crash (Sprint 6, cf.
    /// `AppState::pending_autosave_recovery`).
    pub restore_autosave: bool,
    pub dismiss_autosave_recovery: bool,
    /// Corbeille d'un groupe dans la hiérarchie : demande de confirmation
    /// (roadmap post-audit UX v2 2026-09-04, 3.7) — devient `delete_group`
    /// une fois confirmée.
    pub request_delete_group: Option<String>,
    /// Suppression de groupe confirmée (`AppState::delete_group`).
    pub delete_group: Option<String>,
    /// « Retirer de la liste » sur un projet récent introuvable (roadmap
    /// 3.8) — chemin à oublier (`Settings::forget_recent_project`).
    pub forget_recent_project: Option<String>,
    /// Mode Player : bouton ⏸ tactile / menu pause (roadmap post-audit UX
    /// 2026-09-04, 2.3 et 2.5).
    pub toggle_pause: bool,
    /// Sensibilité souris (Paramètres, roadmap 2.7) — `AppState::mouse_sensitivity`.
    pub mouse_sensitivity: Option<f32>,
    /// Remapping clavier changé (Paramètres › Clavier, roadmap 5.3).
    pub keyboard_bindings: Option<crate::app::settings::KeyboardBindings>,
    /// Menu contextuel : cadrer la sélection (`AppState::frame_selected`).
    pub frame_selected: bool,
    /// Réponses à la modale « modifications non sauvegardées » d'un
    /// changement de scène (cf. `SceneSwitch`, `Editor::pending_switch`).
    pub switch_save: bool,
    pub switch_discard: bool,
    pub switch_cancel: bool,
    pub import: Option<String>,
    pub add: Option<MeshKind>,
    pub delete: Option<usize>,
    pub duplicate: bool,
    pub undo: bool,
    pub redo: bool,
    /// « ⏭ » : avance d'exactement un pas fixe pendant la pause.
    pub step_frame: bool,
    /// Commande saisie dans la console, à exécuter via
    /// `AppState::run_console_command`.
    pub console_command: Option<String>,
    /// « Nouveau projet » : vide la scène.
    pub new_scene: bool,
    /// « Démo mobile » : charge une scène jouable (joystick + saut).
    pub load_demo: bool,
    /// « Démo gameplay » : scène complète (gyro/zone/vie/tap).
    pub load_gameplay: bool,
    /// « Démo contrôleur » : joueur pilotable au joystick + saut, sans script.
    pub load_controller: bool,
    /// « Démo Tour d'ascension » : platforming vertical, sans combat.
    pub load_tower: bool,
    /// « Démo Course infinie » (style Temple Run) : course auto + voies + obstacles.
    pub load_temple_run: bool,
    /// « Scène exemple » (composants optionnels) : référence minimale, pas un niveau.
    pub load_components_demo: bool,
    /// « Carillon à billes » : billes qui font sonner des tubes accordés (`tube()`).
    pub load_carillon: bool,
    /// « Crowd runner » : armée qui grossit aux portes, horde puis boss.
    pub load_crowd: bool,
    /// « Démo Vagues de zombies » : jeu local vs ordinateur, manches de monstres.
    pub load_ai_duel: bool,
    /// « Démo MMORPG » : arène minimale dédiée au test multijoueur PC ↔ mobile.
    pub load_mmorpg: bool,
    /// « Démo Donjon (roguelike) » : 3 salles à vider une à une, arme de départ aléatoire.
    pub load_roguelike: bool,
    /// « Démo Duel (Tekken/Smash) » : arène flottante, rival à plusieurs PV, ring out.
    pub load_brawl: bool,
    /// « Démo Boss » (mode `RoundObjective::Boss`) : arène fermée, adversaire unique à PV massifs.
    pub load_boss: bool,
    /// « Démo Escorte » (mode `RoundObjective::Escorte`) : convoi à mener à destination.
    pub load_escorte: bool,
    /// « Démo Survie » (mode `RoundObjective::Survie`) : vagues qui recommencent en
    /// boucle une fois la dernière vidée, survivre le plus longtemps possible.
    pub load_survie: bool,
    /// « Démo Rééducation » : cibles à atteindre avec le corps (caméra sur le
    /// web, joystick/flèches ailleurs), portage de Mouvéo.
    pub load_reeducation: bool,
    /// « Rivière & cascade » : vitrine de rendu (shader d'eau, forêt dense, brume).
    pub load_riviere: bool,
    /// Bouton « Rejouer » de fin de partie (relance la partie en cours).
    pub restart: bool,
    /// Inventaire d'armes (cf. `weapon_inventory_panel`) : arme choisie par le
    /// joueur, à appliquer via `AppState::select_weapon`.
    pub select_weapon: Option<usize>,
    /// « Utiliser » cliqué dans le panneau 👜 Sac : sorte d'objet à consommer,
    /// à appliquer via `AppState::use_item`.
    pub use_item: Option<crate::scene::ItemKind>,
    /// Fenêtre Multijoueur : « Se connecter » demandé (adresse, pseudo, classe
    /// choisie — Sprint 3, `sprint10audit.md` ; code de partie et mode de
    /// manche choisis — Sprints 20-21, `sprintreflecion.md`, code de partie
    /// vide = salon par défaut).
    pub connect_to_server: Option<(
        String,
        String,
        crate::app::multiplayer::PlayerClass,
        String,
        crate::app::multiplayer::RoundObjective,
    )>,
    /// Fenêtre Multijoueur : « Se déconnecter » demandé.
    pub disconnect_from_server: bool,
    /// « Menu principal » du menu pause (roadmap post-audit UX v2 2026-09-04,
    /// 1.5) : déconnexion, partie relancée, retour à l'écran d'accueil.
    pub main_menu: bool,
    /// Menu pause du plateformer 2D : « Jouer à deux » / « Revenir en solo »
    /// (`AppState::toggle_coop`).
    pub toggle_coop: bool,
    /// Panneau 🎮 Manettes : « Échanger J1 ↔ J2 » (`AppState::gamepad_swap_requested`).
    pub swap_gamepads: bool,
    /// Bouton tactile de saut pressé alors qu'on est vaincu (roadmap v2 1.9) :
    /// allié spectateur suivant, comme la touche de saut au clavier.
    pub cycle_spectate: bool,
    /// Fenêtre Multijoueur : « Démarrer un serveur local » demandé (Sprint 7).
    pub start_local_server: bool,
    /// Fenêtre Multijoueur : « Arrêter le serveur local » demandé (Sprint 7).
    pub stop_local_server: bool,
    /// Widgets HUD `Button` cliqués ce frame (leur champ `action`) — à transmettre à
    /// `AppState::push_hud_event` (délivrés aux scripts via `on_event("hud:<action>")`).
    pub hud_clicks: Vec<String>,
    /// Fenêtre Multijoueur : « Se connecter (compte) » Firebase demandé (email, mot de passe).
    pub firebase_sign_in: Option<(String, String)>,
    /// Fenêtre Multijoueur : « Créer un compte » Firebase demandé (email, mot de passe).
    pub firebase_sign_up: Option<(String, String)>,
    /// Fenêtre Multijoueur : « Envoyer » un message de chat (salon, pseudo, texte).
    pub send_chat_message: Option<(String, String, String)>,
    /// Fenêtre Multijoueur : « Rafraîchir » le chat demandé (salon).
    pub refresh_chat: Option<String>,
    /// Fenêtre Multijoueur : « Rafraîchir le classement » demandé.
    pub refresh_leaderboard: bool,
    /// Fenêtre Multijoueur, section Présence en ligne : rafraîchissement de la
    /// liste demandé (clic ou auto-refresh, Phase L Sprint 1).
    pub refresh_online_players: bool,
    /// Heartbeat de présence à envoyer ce frame (compte connecté + auto-refresh
    /// périodique, Phase L Sprint 1) — distinct de `refresh_online_players` :
    /// celui-ci **écrit** `presence/<uid>`, l'autre le **lit**. Minuteur
    /// **indépendant** (correction du 18 juillet 2026) : tourne tant qu'un
    /// compte est connecté, que la fenêtre Multijoueur soit ouverte ou non —
    /// sinon la fermer en pleine partie faisait disparaître le joueur de la
    /// présence après `PRESENCE_TIMEOUT_MS` (`net::firebase`) alors qu'il
    /// jouait toujours.
    pub presence_heartbeat: bool,
    /// « Aligner au sol » : pose la base de la sélection sur y = 0.
    pub align_ground: bool,
    /// « Réinitialiser transform » : remet rotation/échelle par défaut.
    pub reset_transform: bool,
    /// « Créer un prefab depuis la sélection » (Sprint 96, câblage UI) : sauvegarde
    /// l'objet sélectionné, dans la portée choisie (générale ou scène nommée).
    pub save_as_prefab: Option<crate::assets::PrefabScope>,
    /// Navigateur d'assets, section Prefabs : « Instancier » un prefab (référence
    /// stable `asset-id://<uuid>`).
    pub instantiate_prefab: Option<String>,
    /// « Resynchroniser les instances de prefab » : réapplique chaque template aux
    /// instances liées de la scène (`Scene::sync_prefab_instances`).
    pub sync_prefab_instances: bool,
    /// Suppression de prefab confirmée (portée, nom sans `.json`) — complément
    /// validation : posé seulement après confirmation dans le popup dédié.
    pub delete_prefab: Option<(crate::assets::PrefabScope, String)>,
    /// « Quitter » : ferme l'application.
    pub quit: bool,
    /// Modale de fermeture (modifications non sauvegardées) : « Enregistrer et
    /// quitter » — sauvegarde vers l'emplacement par défaut puis ferme si elle réussit.
    pub quit_save: bool,
    /// Modale de fermeture : « Quitter sans enregistrer ».
    pub quit_discard: bool,
    /// Modale de fermeture : « Annuler » (clic, Échap ou clic hors de la modale).
    pub quit_cancel: bool,
    /// Menu Outils › « Gestionnaire GLB » : lance `glbviewer` (cf. `launch_glb_viewer`)
    /// dans une fenêtre séparée, pour parcourir/prévisualiser `assets/models/`.
    pub launch_glb_viewer: bool,
    pub play_audio: Option<String>,
    /// Fenêtre Paramètres : volume musique/ambiance changé (Sprint 104).
    /// Son coupé/rétabli depuis le bouton 🔇 du HUD joueur (roadmap post-audit
    /// UX v2 2026-09-04, 5.5) — déjà persisté dans `Settings::muted`, reste à
    /// l'appliquer à `AppState::set_muted`.
    pub muted: Option<bool>,
    pub music_volume: Option<f32>,
    /// Fenêtre Paramètres : volume effets sonores changé (Sprint 104).
    pub sfx_volume: Option<f32>,
    /// Fenêtre Paramètres : langue du texte runtime changée (Sprint 130).
    pub locale: Option<crate::app::locale::Locale>,
    /// Fenêtre Paramètres : réduction du screen-shake changée (PHASE I Sprint 1,
    /// accessibilité §16.6) — `hud_scale` n'a pas besoin de ce détour, lu
    /// directement depuis `Settings` aux points de dessin du HUD.
    pub reduce_shake: Option<bool>,
    /// Fenêtre Paramètres : qualité de rendu changée par le joueur (roadmap.md,
    /// audit UX 2026-09-15) — `light_budget`/`bloom_enabled` s'appliquent en
    /// direct via `AppState::render_quality` ; `msaa_samples`/`shadow_size`
    /// restent figés jusqu'au prochain lancement (lus une seule fois à la
    /// création du renderer, cf. `gfx::renderer::resources::new_impl`).
    pub render_quality: Option<crate::app::build_config::RenderQuality>,
    /// Réordonnancement de l'objet sélectionné : `Some(true)` = descendre, `Some(false)` = monter.
    pub move_in_list: Option<bool>,
    /// Réordonnancement par glisser-déposer dans la hiérarchie : `(index source, index cible)`.
    pub reorder: Option<(usize, usize)>,
    /// Clic sur un objet/une lumière dans la hiérarchie : recentrer la caméra
    /// dessus (même effet que la touche F), pour voir immédiatement ce qu'on
    /// vient de sélectionner sans chercher à l'écran.
    pub focus_selection: bool,
    /// Sélectionner **et** cadrer cet objet — ligne du contrôle qualité APK
    /// cliquée (roadmap post-audit UX v2 2026-09-04, 6.3).
    pub focus_object: Option<usize>,
    /// Toolbar « Run Device » : ouvrir le panneau de build et installer sur l'appareil.
    pub run_device: bool,
    /// Menu « Paramètres projet » : ouvrir aussi la fenêtre Paramètres (clé IA…).
    pub open_settings: bool,
    /// Génération IA d'un script : `(index objet, requête DeepSeek)`.
    pub ai_generate: Option<(usize, crate::app::ai::AiRequest)>,
    /// Génération IA d'une scène : `(requête, remplacer ?)` (sinon ajout à la scène).
    pub ai_generate_scene: Option<(crate::app::ai::AiRequest, bool)>,
    /// Demande d'ouverture de la fenêtre « Générer une scène (IA) ».
    pub open_ai_scene: bool,
    /// Demande d'ouverture de la fenêtre « Nouveau projet » guidée (Sprint 113d).
    pub open_new_project_wizard: bool,
    /// Demande d'ouverture de la fenêtre « Ajouter un objet » simplifiée (Sprint 113d).
    pub open_add_object_cards: bool,
    /// Définir la caméra de jeu sur la vue actuelle.
    pub set_game_camera: bool,
    /// Retirer la caméra de jeu.
    pub clear_game_camera: bool,
    /// Optimisation mobile : réduire les textures au-delà de N px.
    pub optimize_textures: Option<u32>,
    /// Optimisation mobile : limiter le nombre de lumières ponctuelles.
    pub limit_lights: Option<usize>,
    /// Convertir les textures aux puissances de 2 (compression GPU mobile).
    pub convert_textures_pot: bool,
    /// Bake lighting : figer les lumières ponctuelles en émission statique.
    pub bake_lighting: bool,
    /// Mode performance Android : optimisations groupées (textures + lumières).
    pub perf_mode: bool,
    /// Préset qualité par plateforme (Sprint 126) — généralisation de `perf_mode`
    /// en plusieurs niveaux nommés (cf. `app::asset_ops::QualityPreset`).
    pub apply_quality_preset: Option<crate::app::asset_ops::QualityPreset>,
    /// Rassembler les assets externes dans le dossier projet (asset://).
    pub collect_assets: bool,
    /// Édition : couper / copier / coller / tout sélectionner / grouper / dégrouper.
    pub cut: bool,
    pub copy: bool,
    pub paste: bool,
    pub select_all: bool,
    pub group: bool,
    pub ungroup: bool,
    /// Aligner la sélection sur la primaire le long d'un axe (0=X, 1=Y, 2=Z).
    pub align_axis: Option<usize>,
    /// Distribuer la sélection à intervalles égaux le long d'un axe.
    pub distribute_axis: Option<usize>,
    /// Basculer l'affichage de la grille de référence.
    pub toggle_grid: bool,
    /// Basculer l'aimantation (snap) au déplacement.
    pub toggle_snap: bool,
    /// Nouvelle vue de debug demandée : Éclairé/Normales/Profondeur.
    pub set_debug_view: Option<crate::app::DebugView>,
}

impl Editor {
    pub fn new(device: &wgpu::Device, color_format: wgpu::TextureFormat, window: &Window) -> Self {
        let ctx = egui::Context::default();
        // Disposition de la session précédente (position/taille de chaque
        // fenêtre flottante, largeur des panneaux, sections repliées) —
        // roadmap post-audit UX v2 2026-09-04, 6.4.
        load_layout(&ctx);
        let winit_state = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        let renderer = egui_wgpu::Renderer::new(
            device,
            color_format,
            egui_wgpu::RendererOptions {
                msaa_samples: 1,
                depth_stencil_format: None,
                dithering: true,
                predictable_texture_filtering: false,
            },
        );
        // Ouvre automatiquement le journal de crash s'il y en a un à consulter —
        // l'utilisateur n'a pas à savoir qu'un menu Aide existe pour le trouver.
        let crash_log_text = crate::crash_log::read();
        let settings = crate::app::settings::Settings::load();
        let mut panels = Panels {
            crash_log: crash_log_text.is_some(),
            ..Default::default()
        };
        Self::restore_open_windows(&mut panels, &settings.open_windows);
        // Choix de l'écran d'accueil restaurés (roadmap post-audit UX v2
        // 2026-09-04, 1.4) : serveur, classe et salon du dernier lancement.
        let mp_server_url = if settings.server_url.trim().is_empty() {
            crate::app::network_client::DEFAULT_SERVER_URL.to_string()
        } else {
            settings.server_url.clone()
        };
        let mp_class = crate::app::multiplayer::PlayerClass::from_u8(settings.player_class);
        let mp_room_code = settings.player_room.clone();

        let mut editor = Editor {
            ctx,
            winit_state,
            renderer,
            export: export::ExportPanel::new(),
            hier_filter: String::new(),
            hier_new_group: String::new(),
            hier_rename: None,
            panels,
            settings,
            ai_prompt: String::new(),
            ai_scene_prompt: String::new(),
            ai_scene_replace: true,
            ai_history: Vec::new(),
            mp_server_url,
            mp_name: String::new(),
            mp_class,
            mp_email: String::new(),
            mp_password: String::new(),
            mp_lobby_code: "default".to_string(),
            mp_room_code,
            mp_objective: crate::app::multiplayer::RoundObjective::Vagues,
            mp_chat_input: String::new(),
            console_input: String::new(),
            hud_preview: HudPreview::default(),
            hud_widget_new_id: String::new(),
            hud_image_cache: HudImageCache::default(),
            crash_log_text,
            mp_last_chat_refresh: None,
            mp_last_presence_refresh: None,
            mp_last_presence_heartbeat: None,
            local_server: None,
            local_server_addr: None,
            toasts: toasts::Toasts::default(),
            pending_switch: None,
            net_last_status: None,
            net_banner: None,
            pause_restart_confirm: false,
            jump_touch_was_held: false,
            file_dialogs: FileDialogs::default(),
            last_layout_save: crate::time_compat::Instant::now(),
        };
        // `settings.json` illisible, copié en `.bak` (roadmap post-audit UX v2
        // 2026-09-04, 3.8) : signalé en toast — journalisé **après** la
        // création des toasts, qui ne relisent pas ce qui précède.
        if let Some(warning) = editor.settings.load_warning.take() {
            log::warn!("{warning}");
        }
        editor
    }

    /// Réglages courants (clé API DeepSeek, config Firebase…) — lecture seule,
    /// pour les appelants (ex. `Renderer`) qui doivent construire une requête
    /// à partir de la config sans dupliquer l'état.
    pub fn settings(&self) -> &crate::app::settings::Settings {
        &self.settings
    }

    /// Enregistre un projet dans les récents et persiste immédiatement
    /// (Sprint 4) — appelé après toute ouverture ou création réussie
    /// (`gfx::renderer`, seul endroit qui a à la fois `Editor` et
    /// `AppState::current_project` disponibles).
    pub(crate) fn note_recent_project(&mut self, name: &str, root: &std::path::Path) {
        let now = crate::time_compat::SystemTime::now()
            .duration_since(crate::time_compat::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.settings.record_recent_project(name, root, now);
    }

    /// « Ignorer » dans la modale d'autosave (roadmap post-audit UX v2
    /// 2026-09-04, 3.3) : mémorisé dans les réglages pour ne pas reposer la
    /// question à chaque lancement tant qu'aucune autosave plus récente
    /// n'apparaît.
    pub(crate) fn ignore_autosave(&mut self, path: &std::path::Path) {
        self.settings.ignore_autosave(path);
    }

    /// La restauration de l'autosave la plus récente a échoué et la
    /// précédente est maintenant proposée (roadmap 3.3) — la modale l'explique.
    pub(crate) fn note_autosave_fallback(&mut self) {
        self.panels.autosave_fallback = true;
    }

    /// Échec d'ouverture/création de projet à montrer en modale (roadmap
    /// post-audit UX v2 2026-09-04, 3.8).
    pub(crate) fn set_open_error(&mut self, message: String) {
        self.panels.open_error = Some(message);
    }

    /// Adresse locale par défaut du serveur lancé par l'éditeur (Sprint 7) —
    /// même port par défaut que `src/bin/server.rs::DEFAULT_ADDR`.
    const LOCAL_SERVER_ADDR: &'static str = "127.0.0.1:7777";

    pub(crate) fn local_server_is_running(&self) -> bool {
        self.local_server.is_some()
    }

    pub(crate) fn local_server_pid(&self) -> Option<u32> {
        self.local_server.as_ref().map(std::process::Child::id)
    }

    pub(crate) fn local_server_address(&self) -> Option<&str> {
        self.local_server_addr.as_deref()
    }

    /// Démarre `src/bin/server.rs` en processus enfant (Sprint 7, 7.1),
    /// écoutant sur [`Self::LOCAL_SERVER_ADDR`]. Attend jusqu'à 2 s que le
    /// port accepte avant de renvoyer, pour que l'appelant puisse enchaîner
    /// une auto-connexion (7.4) sans lancer une tentative vouée à l'échec.
    /// Refuse un second démarrage tant qu'un serveur local tourne déjà.
    pub(crate) fn start_local_server(&mut self) -> Result<String, String> {
        if self.local_server.is_some() {
            return Err("un serveur local tourne déjà".to_string());
        }
        let path = sibling_binary_path("server")?;
        let child = std::process::Command::new(&path)
            .env("RUSTEEGEAR_SERVER_ADDR", Self::LOCAL_SERVER_ADDR)
            .spawn()
            .map_err(|e| format!("lancement de {} impossible : {e}", path.display()))?;
        log::info!(
            "Serveur local lancé (PID {}) sur {}",
            child.id(),
            Self::LOCAL_SERVER_ADDR
        );
        self.local_server = Some(child);
        self.local_server_addr = Some(Self::LOCAL_SERVER_ADDR.to_string());
        // Reflète l'adresse dans le champ de connexion — cohérent avec
        // l'auto-connexion (7.4) qui utilise cette même adresse.
        self.mp_server_url = format!("ws://{}", Self::LOCAL_SERVER_ADDR);
        if !wait_for_tcp_port(Self::LOCAL_SERVER_ADDR, std::time::Duration::from_secs(2)) {
            log::warn!(
                "Serveur local : le port {} n'a pas répondu sous 2 s — il peut être encore \
                 en train de démarrer, réessaie de te connecter dans un instant.",
                Self::LOCAL_SERVER_ADDR
            );
        }
        Ok(Self::LOCAL_SERVER_ADDR.to_string())
    }

    /// Paramètres de connexion courants de la fenêtre Multijoueur (pseudo,
    /// classe, salon, mode), avec `server_url` substitué — pour l'auto-
    /// connexion de l'hôte après `start_local_server` (Sprint 7, 7.4) : mêmes
    /// valeurs que celles envoyées par le bouton « Se connecter ».
    pub(crate) fn multiplayer_connect_params(
        &self,
        server_url: &str,
    ) -> (
        String,
        String,
        crate::app::multiplayer::PlayerClass,
        String,
        crate::app::multiplayer::RoundObjective,
    ) {
        (
            server_url.to_string(),
            self.mp_name.clone(),
            self.mp_class,
            self.mp_room_code.clone(),
            self.mp_objective,
        )
    }

    /// Arrête le serveur local (Sprint 7, 7.1) — sans effet si aucun ne
    /// tourne. `kill()` + `wait()` (pas juste `kill()`) : réclamer le process
    /// évite un zombie tant que l'éditeur tourne encore.
    pub(crate) fn stop_local_server(&mut self) {
        let Some(mut child) = self.local_server.take() else {
            return;
        };
        self.local_server_addr = None;
        if let Err(e) = child.kill() {
            log::warn!("arrêt du serveur local : {e}");
        }
        let _ = child.wait();
        log::info!("Serveur local arrêté.");
    }

    /// Ouvre/ferme la fenêtre Multijoueur — bouton Start de la manette
    /// (`App::recompute_action_buttons`), même fenêtre que le menu Outils.
    pub fn toggle_multiplayer_window(&mut self) {
        self.panels.multiplayer = !self.panels.multiplayer;
    }

    /// Masque/affiche les widgets HUD de Play — bouton Select de la manette.
    /// Cf. `Panels::hud_hidden` : l'alerte vitale (vignette de dégâts, barre
    /// de vie) n'est jamais masquée.
    pub fn toggle_play_hud(&mut self) {
        self.panels.hud_hidden = !self.panels.hud_hidden;
    }

    /// Ouvre/ferme les Paramètres du mode Player (Sprint 2, config hors
    /// éditeur) — bouton Start de la manette, menu pause ou bouton ⚙ de
    /// l'accueil (plus Tab, réservée au classement : roadmap post-audit UX v2
    /// 2026-09-04, 1.6), uniquement en mode `--player`/mobile. Réutilise le
    /// même indicateur `panels.settings` que la fenêtre Paramètres complète de
    /// l'éditeur desktop : les deux chemins (`run` et `run_player_overlay`) sont
    /// mutuellement exclusifs par frame (cf. `Renderer::render`), donc aucun
    /// conflit d'état entre les deux usages de ce champ.
    pub fn toggle_player_settings(&mut self) {
        self.panels.settings = !self.panels.settings;
        // Paramètres, Aide et menu pause sont exclusifs (roadmap post-audit UX
        // v2 2026-09-04, 1.3) — l'aide s'empilait par-dessus les paramètres.
        if self.panels.settings {
            self.panels.help = false;
        }
    }

    /// Ouvre/ferme la carte plein écran du mode Player (touche `M`, cf.
    /// [src/lib.rs](../lib.rs)) — affiche joueur/alliés/créatures sur
    /// `AppState::minimap_data`, cadrée automatiquement (pas de pan/zoom,
    /// contrairement à la mini-carte flottante de l'éditeur).
    pub fn toggle_player_map(&mut self) {
        self.panels.map_open = !self.panels.map_open;
    }

    /// Aide en jeu (F1) — roadmap post-audit UX 2026-09-04, 5.5.
    pub fn toggle_help(&mut self) {
        self.panels.help = !self.panels.help;
        // Exclusif avec Paramètres (roadmap v2 1.3), cf. `toggle_player_settings`.
        if self.panels.help {
            self.panels.settings = false;
        }
    }

    /// Fenêtre « ⌨ Raccourcis clavier » (F1 hors Play, roadmap post-audit UX
    /// v2 2026-09-04, 4.3) — F1 dans l'éditeur ne faisait rien.
    pub fn toggle_shortcuts(&mut self) {
        self.panels.shortcuts = !self.panels.shortcuts;
    }

    /// Une fenêtre du mode Player (Paramètres, aide, carte, journal de crash)
    /// est-elle ouverte ? Le curseur souris capturé pendant la partie (roadmap
    /// post-audit UX v2 2026-09-04, 5.6) est rendu tant que c'est vrai.
    pub fn player_overlay_open(&self) -> bool {
        self.panels.settings || self.panels.help || self.panels.map_open || self.panels.crash_log
    }

    /// Coupe/rétablit le son (touche `0`, roadmap v2 5.5), persiste le réglage
    /// et renvoie le nouvel état — l'appelant l'applique à `AppState::set_muted`.
    pub fn toggle_mute(&mut self) -> bool {
        self.settings.muted = !self.settings.muted;
        self.settings.save();
        self.settings.muted
    }

    /// Points egui par pixel physique (facteur d'échelle × zoom de l'interface)
    /// — pour convertir la position d'un doigt winit (pixels physiques) dans le
    /// repère des zones tactiles (`PlayerInput::touch_zones`, roadmap v2 5.1).
    pub fn pixels_per_point(&self) -> f32 {
        self.ctx.pixels_per_point()
    }

    /// Une fenêtre/zone egui occupe-t-elle ce point (en points) ? Cf.
    /// `hud::egui_owns_point` — un doigt posé dessus est laissé à egui.
    pub fn ui_owns_point(&self, p: egui::Pos2) -> bool {
        hud::egui_owns_point(&self.ctx, p)
    }

    /// Fenêtres flottantes à mémoriser entre deux lancements (roadmap 5.4).
    const PERSISTED_WINDOWS: [&'static str; 8] = [
        "console",
        "profiler",
        "shortcuts",
        "multiplayer",
        "assets",
        "scripts",
        "hud_widgets_editor",
        "script_editor",
    ];

    fn open_windows(&self) -> Vec<String> {
        let p = &self.panels;
        let flags = [
            p.console,
            p.profiler,
            p.shortcuts,
            p.multiplayer,
            p.assets,
            p.scripts,
            p.hud_widgets_editor,
            p.script_editor,
        ];
        Self::PERSISTED_WINDOWS
            .iter()
            .zip(flags)
            .filter(|(_, open)| *open)
            .map(|(name, _)| (*name).to_string())
            .collect()
    }

    fn restore_open_windows(panels: &mut Panels, names: &[String]) {
        let has = |n: &str| names.iter().any(|w| w == n);
        panels.console = has("console");
        panels.profiler = has("profiler");
        panels.shortcuts = has("shortcuts");
        panels.multiplayer = has("multiplayer");
        panels.assets = has("assets");
        panels.scripts = has("scripts");
        panels.hud_widgets_editor = has("hud_widgets_editor");
        panels.script_editor = has("script_editor");
    }

    /// Persiste la liste des fenêtres ouvertes quand elle change (une écriture
    /// par bascule, pas par frame).
    fn sync_open_windows(&mut self) {
        let now = self.open_windows();
        if now != self.settings.open_windows {
            self.settings.open_windows = now;
            self.settings.save();
        }
    }

    /// Panneau « 📊 Profiler FPS » ouvert ? Lu par `Renderer::render` (Sprint 112)
    /// pour ne payer le coût des timestamp queries GPU que quand ce panneau est
    /// visible — même logique que `fps_history`, qui ne s'accumule aussi que là.
    pub fn profiler_open(&self) -> bool {
        self.panels.profiler
    }

    /// Pose le résultat de `AppState::save_selected_as_prefab` (succès ou échec), lu
    /// la frame suivante par le popup de validation (`windows::prefab_feedback_popup`)
    /// — posé par l'appelant (`gfx::renderer`) juste après avoir traité
    /// `UiActions::save_as_prefab`.
    pub fn set_prefab_feedback(&mut self, result: Result<String, String>) {
        self.panels.prefab_feedback = Some(result);
    }

    /// Mode Player : dessine **uniquement** les contrôles tactiles en surimpression
    /// (pas de panneaux d'éditeur) et met à jour l'état d'entrée lu par les scripts.
    /// Ajoute aussi un petit overlay Multijoueur (adresse + pseudo +
    /// connecter/déconnecter) repliable, pour rejoindre un serveur RusteeGear
    /// depuis un APK — les actions demandées sont renvoyées dans un
    /// `UiActions` (même convention que `run`) pour être traitées par l'appelant.
    #[allow(clippy::too_many_arguments)] // états distincts à passer à l'overlay
    pub fn run_player_overlay(
        &mut self,
        window: &Window,
        scene: &Scene,
        input_state: &mut crate::app::PlayerInput,
        device_preview: bool,
        device_portrait: bool,
        // Vie à afficher (`AppState::displayed_health`, roadmap v2 1.2) : celle
        // du serveur en ligne, la vie solo sinon.
        hud_health: Option<f32>,
        damage_flash: f32,
        ally_down_flash: f32,
        ally_marker: Option<(glam::Mat4, glam::Vec3)>,
        palier_flash: f32,
        palier_level: u32,
        game_time: Option<f32>,
        score: u32,
        lost: bool,
        won: bool,
        wave: u32,
        deaths: u32,
        run_time: f32,
        hud_texts: &std::collections::HashMap<String, String>,
        restart: &mut bool,
        paused: bool,
        resume: &mut bool,
        net_status: &str,
        net_connected: bool,
        // État structuré de la connexion + latence (roadmap post-audit UX v2
        // 2026-09-04, 2.2/2.6) : la pastille ne se déduit plus du texte.
        net_hud: crate::app::network_client::NetHudInfo,
        weapon_label: &str,
        ability: Option<crate::app::ability_hud::AbilityHud>,
        view_proj: glam::Mat4,
        world_labels: &[crate::app::world_labels::WorldLabel],
        defeated: bool,
        death_cause: Option<crate::net::protocol::DeathCause>,
        kills: u32,
        assists: u32,
        weapon_inventory: &[(&str, [f32; 3])],
        selected_weapon: usize,
        item_inventory: &[(crate::scene::ItemKind, u32)],
        roster: &[RosterEntry],
        round_summary: Option<&[crate::net::protocol::RoundPlayerSummary]>,
        round_summary_won: bool,
        round_contract_label: Option<&str>,
        wave_banner_flash: f32,
        wave_banner_wave: u32,
        minimap: &crate::app::MinimapData,
        locale: crate::app::locale::Locale,
        // Écran d'accueil à afficher (`AppState::welcome_pending`, roadmap 2.1).
        welcome_pending: &mut bool,
        // Raison du retour à l'écran d'accueil (`AppState::welcome_error`,
        // roadmap post-audit UX v2 2026-09-04, 2.4).
        welcome_error: Option<&str>,
        // Allié suivi en caméra spectateur (`AppState::spectate_target`, roadmap 5.6).
        spectating: Option<&str>,
        // Interface tactile à dessiner (`AppState::touch_ui_active`, roadmap v2 1.1).
        touch_ui: bool,
        // Tab maintenue : classement déplié (roadmap v2 1.6).
        roster_held: bool,
        // Marges sûres système en pixels physiques (`AppState::safe_insets_px`,
        // roadmap post-audit UX v2 2026-09-04, 5.4), `None` si inconnues.
        safe_insets_px: Option<[f32; 4]>,
        // Manettes connectées et joueur attribué (`AppState::gamepad_hud`).
        gamepad_hud: &crate::app::GamepadHudInfo,
    ) -> (egui::FullOutput, UiActions) {
        let raw_input = self.winit_state.take_egui_input(window);
        self.ctx
            .set_zoom_factor(self.settings.ui_scale.clamp(0.6, 2.0));
        let mobile = &scene.mobile;
        // Pseudo pré-rempli une seule fois : celui mémorisé, sinon un invité
        // généré **et persisté** (roadmap post-audit UX v2 2026-09-04, 1.7) —
        // avant, chaque lancement tirait un nouvel « InvitéNNNN ».
        if *welcome_pending && self.mp_name.trim().is_empty() {
            if self.settings.player_name.trim().is_empty() {
                self.settings.player_name = crate::guest_name();
                self.settings.save();
            }
            self.mp_name = self.settings.player_name.clone();
        }
        if !paused {
            self.pause_restart_confirm = false;
        }
        // Texte spectateur (roadmap v2 1.9) : la touche de saut réelle, ou le
        // bouton tactile de la scène.
        let jump_button = scene
            .objects
            .iter()
            .find_map(|o| {
                o.controller
                    .as_ref()
                    .filter(|c| c.input)
                    .map(|c| c.jump_button.clone())
            })
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| "Saut".to_string());
        let switch_key = if touch_ui && mobile.any() {
            jump_button.clone()
        } else {
            crate::app::input::key_label(&self.settings.keyboard.jump)
        };
        let mut actions = UiActions::default();
        // Bannière d'événement réseau (roadmap 2.2) : à chaque changement de
        // `net_status` (sauf le tout premier), le texte s'affiche 3,5 s en haut.
        if self.net_last_status.as_deref() != Some(net_status) {
            if self.net_last_status.is_some() && !net_status.is_empty() {
                self.net_banner =
                    Some((net_status.to_string(), crate::time_compat::Instant::now()));
            }
            self.net_last_status = Some(net_status.to_string());
        }
        const NET_BANNER_S: f32 = 3.5;
        let net_banner = self.net_banner.as_ref().and_then(|(text, t0)| {
            let age = t0.elapsed().as_secs_f32();
            (age < NET_BANNER_S).then(|| (text.clone(), 1.0 - (age / NET_BANNER_S).powi(2)))
        });
        if net_banner.is_none() {
            self.net_banner = None;
        }
        // Pastille depuis l'état structuré (roadmap post-audit UX v2
        // 2026-09-04, 2.2) : une socket sans `Welcome` est « Connexion… »
        // (ambre), jamais verte — `net_connected` ne sert plus qu'à la
        // fenêtre 🌐 (Rejoindre/Quitter).
        let net_kind: u8 = crate::app::network_client::net_pill_kind(net_hud.state);
        let net_rtt_ms = net_hud.rtt_ms;
        let mp_server_url = &mut self.mp_server_url;
        let mp_name = &mut self.mp_name;
        let mp_class = &mut self.mp_class;
        let mp_room_code = &mut self.mp_room_code;
        let settings = &mut self.settings;
        let settings_open = &mut self.panels.settings;
        let help_open = &mut self.panels.help;
        let gamepads_open = &mut self.panels.gamepads;
        let crash_open = &mut self.panels.crash_log;
        let crash_confirm = &mut self.panels.crash_log_confirm_delete;
        let crash_log_text = &mut self.crash_log_text;
        let map_open_ref = &mut self.panels.map_open;
        let map_open = *map_open_ref;
        let map_zoom = &mut self.panels.map_zoom;
        let map_pan = &mut self.panels.map_pan;
        let restart_confirm = &mut self.pause_restart_confirm;
        let jump_touch_was_held = &mut self.jump_touch_was_held;
        let hud_image_cache = &mut self.hud_image_cache;
        let output = self.ctx.run_ui(raw_input, |ui| {
            let ctx = ui.ctx();
            let hud_scale = settings.hud_scale;
            // `screen` : toute la zone de jeu (fond de la carte, voile de pause,
            // vignette) ; `area` : la même moins les marges sûres, pour **tout**
            // le HUD (roadmap post-audit UX v2 2026-09-04, 5.4 — seul le stick
            // se rentrait, la barre de vie et la pastille passaient sous
            // l'encoche). Insets système (pixels physiques → points) en
            // plancher, marge de repli de la scène (`safe_area`) par-dessus.
            let screen = play_area_rect(ctx.content_rect(), device_preview, device_portrait);
            let ppp = ctx.pixels_per_point().max(0.1);
            let system_pt = safe_insets_px.map(|px| px.map(|v| v / ppp));
            let insets = crate::app::touch::safe_insets(screen, system_pt, mobile.safe_area);
            let area = crate::app::touch::inset_rect(screen, insets);
            if device_preview {
                device_bezel(ctx, screen);
                touch_feedback(ctx, screen);
            }
            // Écran d'accueil (roadmap 2.1 ; v2 1.4) : seul par-dessus la 3D —
            // pas de HUD, de pastille ni de contrôles tactiles derrière (le jeu
            // est gelé par `gfx::renderer::frame`), juste Paramètres/Aide s'ils
            // ont été ouverts depuis ses boutons ⚙ / ?.
            if *welcome_pending {
                input_state.joy = (0.0, 0.0);
                input_state.touch_thrust = 0.0;
                input_state.touch_turn = 0.0;
                input_state.touch_look = (0.0, 0.0);
                input_state.buttons.clear();
                input_state.touch_stick = None;
                input_state.touch_zones = None;
                if let Some(choice) = windows::player_welcome_window(
                    ctx,
                    area,
                    mp_name,
                    mp_class,
                    mp_room_code,
                    mp_server_url,
                    settings.last_play_online,
                    welcome_error,
                    locale,
                    &mut actions,
                    settings_open,
                    help_open,
                    scene.ability_bar,
                ) {
                    *welcome_pending = false;
                    *settings_open = false;
                    *help_open = false;
                    // Choix mémorisés (roadmap v2 1.4) : pseudo, classe, salon,
                    // serveur, en ligne / seul.
                    let online = choice == windows::WelcomeChoice::Online;
                    let server =
                        if mp_server_url.trim() == crate::app::network_client::DEFAULT_SERVER_URL {
                            String::new()
                        } else {
                            mp_server_url.trim().to_string()
                        };
                    let changed = settings.player_name != mp_name.trim()
                        || settings.player_class != mp_class.to_u8()
                        || settings.player_room != mp_room_code.trim()
                        || settings.last_play_online != online
                        || settings.server_url != server;
                    if changed {
                        settings.player_name = mp_name.trim().to_string();
                        settings.player_class = mp_class.to_u8();
                        settings.player_room = mp_room_code.trim().to_string();
                        settings.last_play_online = online;
                        settings.server_url = server;
                        settings.save();
                    }
                }
                if *settings_open {
                    windows::player_settings_window(
                        ctx,
                        settings_open,
                        settings,
                        &mut actions,
                        locale,
                    );
                }
                windows::help_window(
                    ctx,
                    help_open,
                    locale,
                    touch_ui && mobile.any(),
                    scene.ability_bar,
                );
                windows::crash_log_window(ctx, crash_open, crash_log_text, crash_confirm, locale);
                return;
            }
            if damage_flash > 0.0 {
                damage_vignette(ctx, screen, damage_flash);
            }
            if ally_down_flash > 0.0 {
                ally_down_banner(ctx, area, ally_down_flash, locale, hud_scale, ally_marker);
            }
            if palier_flash > 0.0 {
                palier_banner(ctx, area, palier_flash, palier_level, locale, hud_scale);
            }
            // Jeu solo « arcade » (mode plateformer 2D, `Scene::platformer`, ou
            // `Scene::arcade_hud` — démo Rééducation) : aucun HUD MMORPG (vie, arme,
            // frags, équipe, inventaire, mini-carte, réseau) — seuls les widgets
            // déclaratifs de la scène (`hud_widgets`) s'affichent.
            let arcade = scene.platformer.is_some() || scene.arcade_hud;
            if !arcade && let Some(h) = hud_health.or_else(|| mobile.health_bar.then_some(1.0)) {
                health_bar(ctx, area, h, hud_scale, settings.colorblind);
            }
            // ⏸ / 🔇 / Carte / ? (roadmap 2.5, 5.5 ; v2 5.3/5.5) — calculés ici,
            // avant `boss_health_bar`, pour que ce dernier connaisse déjà
            // `top.rect.left()` et évite le groupe de boutons (roadmap post-audit
            // UX 2026-09-15, collision barre de vie du boss / boutons sur mobile
            // étroit) — même bord mesuré que `net_status_pill` reçoit plus bas.
            // L'empilement visuel (quel calque est au-dessus) reste piloté par
            // `egui::Order` (Tooltip au-dessus de Foreground), pas par cet ordre
            // d'appel : avancer ce bloc ne change donc pas le rendu des boutons
            // eux-mêmes, seulement la disponibilité de leur rect mesuré.
            // Page hôte qui dessine le HUD elle-même (`Scene::hud_widgets_hidden`,
            // PhysioTech.ch) : elle a ses propres boutons Pause / Arrêter.
            let top = if scene.hud_widgets_hidden {
                TopButtons {
                    pause: false,
                    map: false,
                    help: false,
                    mute: false,
                    pads: false,
                    // Aucun bouton réellement dessiné dans ce mode (page hôte
                    // qui gère son propre Pause/Arrêter) : `rect.left()` doit
                    // valoir « aucune réservation », même convention que
                    // `play_rect.right()` passé à `boss_health_bar` depuis
                    // l'aperçu HUD de l'éditeur ci-dessous (`buttons_left`
                    // borné par `.min(area.right())` dans `boss_health_bar` /
                    // `net_status_pill`) — PAS `Rect::ZERO`, dont `.left()`
                    // vaut 0.0 et se lit à tort comme « boutons collés au
                    // bord gauche », forçant `boss_health_bar` à toujours
                    // passer sous un groupe de boutons qui n'existe pas.
                    rect: egui::Rect::from_min_size(
                        egui::pos2(area.right(), area.top()),
                        egui::Vec2::ZERO,
                    ),
                }
            } else {
                mobile_top_buttons(
                    ctx,
                    area,
                    paused,
                    settings.muted,
                    map_open,
                    locale,
                    scene.platformer.is_some(),
                )
            };
            // Décalages persistés dans la scène (Scene::hud_layout) : pas de
            // glisser possible ici (`draggable: false`), l'overlay mobile autonome n'a
            // pas de panneau 👁 Aperçu HUD — copies locales, `scene` n'est pas `&mut`.
            let mut layout = scene.hud_layout;
            if !arcade {
                world_health_labels(
                    ctx,
                    area,
                    view_proj,
                    world_labels,
                    hud_scale,
                    settings.colorblind,
                );
                wave_hud(ctx, area, scene, wave, locale, hud_scale);
                for (row, &(boss_name, phase_label)) in hud::BOSSES.iter().enumerate() {
                    boss_health_bar(
                        ctx,
                        area,
                        scene,
                        hud_scale,
                        settings.colorblind,
                        top.rect.left(),
                        boss_name,
                        phase_label,
                        row,
                    );
                }
                // Kit de capacités : la barre 1-2-3-4 remplace l'arme équipée
                // (cf. `hud::ability_bar`). Ni l'une ni l'autre sur tactile
                // (15 septembre 2026) : ability_bar est un pur painter sans
                // hit-test qui se superposait déjà visuellement à la vraie
                // grille d'action tactile (`mobile_overlay`, boutons Mêlée/
                // Bouclier/Ruée/Soin désormais tous câblés — cf.
                // `Controller::block_button`/`dash_button`) ; deux
                // représentations concurrentes de la même action (une
                // cliquable, une non) seraient une source de confusion, pas
                // une aide.
                let hide_for_touch = touch_ui && mobile.any();
                if let Some(hud) = ability.filter(|_| scene.ability_bar && !hide_for_touch) {
                    ability_bar(ctx, area, &hud, locale, hud_scale);
                } else if !hide_for_touch {
                    weapon_hud(
                        ctx,
                        area,
                        weapon_label,
                        &mut layout.weapon_hud,
                        false,
                        locale,
                        hud_scale,
                    );
                }
                // Frags (GAMEDESIGN_EN_LIGNE.md, brique de progression MMORPG) : toujours
                // affiché en Play, contrairement au score de `collectibles_hud` juste en
                // dessous, qui ne s'affiche que si la scène a des collectibles (la carte
                // multijoueur n'en a pas — cf. docs/audits/editor.md pour l'absence de
                // score en ligne que ce HUD dédié corrige).
                kills_hud(
                    ctx,
                    area,
                    kills,
                    assists,
                    &mut layout.kills,
                    false,
                    locale,
                    hud_scale,
                    hud::boss_hud_extra_offset(area, scene, hud_scale, top.rect.left()),
                );
                multiplayer_roster_panel(
                    ctx,
                    area,
                    roster,
                    &mut layout.roster,
                    false,
                    locale,
                    settings.colorblind,
                );
                if scene_has_ranged_weapon(scene) {
                    crosshair(ctx, area, &mut layout.crosshair, false, hud_scale);
                    weapon_inventory_panel(
                        ctx,
                        area,
                        weapon_inventory,
                        selected_weapon,
                        &mut layout.weapon_inventory,
                        false,
                        &mut actions,
                        locale,
                    );
                }
                item_inventory_panel(
                    ctx,
                    area,
                    item_inventory,
                    &mut layout.item_inventory,
                    false,
                    &mut actions,
                    locale,
                );
            }
            if !arcade && let Some((c, t)) = scene.collectibles() {
                collectibles_hud(ctx, area, c, t, game_time, score, locale, hud_scale);
            }
            // Écran de fin de manche détaillé (Phase H, Sprint 1) : prioritaire
            // sur `lose_banner`/le texte minimal de `collectibles_hud` dès
            // qu'un salon réseau a diffusé un résumé — sinon (démo solo, pas
            // de salon) on retombe sur les bannières historiques ci-dessous.
            if let Some(summary) = round_summary {
                round_summary_banner(
                    ctx,
                    area,
                    round_summary_won,
                    summary,
                    round_contract_label,
                    locale,
                    hud_scale,
                );
            } else if lost {
                lose_banner(ctx, area, locale, hud_scale);
            } else if defeated {
                defeated_banner(
                    ctx,
                    area,
                    death_cause,
                    locale,
                    hud_scale,
                    spectating,
                    &switch_key,
                );
            } else if paused {
                // Menu pause (Phase J, `sprintreflecion.md`) : exclusif avec les
                // bannières de fin de manche ci-dessus, jamais simultané en pratique
                // (`AppState::toggle_pause` ne s'arme qu'en Play actif). Paramètres
                // ou Aide ouverts depuis le menu : les boutons se retirent, le
                // voile reste (roadmap v2 1.3).
                if *settings_open || *help_open {
                    pause_veil(ctx, screen);
                } else {
                    let coop_mode = scene.platformer.map(|p| p.coop);
                    let choice = pause_menu(
                        ctx,
                        area,
                        locale,
                        hud_scale,
                        net_connected,
                        restart_confirm,
                        coop_mode,
                    );
                    if choice.resume {
                        *resume = true;
                    }
                    if choice.restart {
                        *restart = true;
                    }
                    if choice.settings {
                        *settings_open = true;
                        *help_open = false;
                    }
                    if choice.main_menu {
                        actions.main_menu = true;
                    }
                    if choice.coop_toggle {
                        actions.toggle_coop = true;
                    }
                    if choice.disconnect {
                        actions.disconnect_from_server = true;
                    }
                    if choice.quit {
                        actions.quit = true;
                    }
                }
            }
            if wave_banner_flash > 0.0 {
                wave_start_banner(
                    ctx,
                    area,
                    wave_banner_wave,
                    wave_banner_flash,
                    locale,
                    hud_scale,
                );
            }
            // Fin de partie (gagné/perdu) : bouton « Rejouer » in-game (essentiel sur APK).
            // `round_summary_won` prime sur `won` (local, pensé pour un joueur
            // solo) dès qu'un résumé de salon réseau est présent.
            let round_over = won || lost || round_summary.is_some();
            let round_display_won = round_summary.map_or(won, |_| round_summary_won);
            if round_over && restart_button(ctx, area, round_display_won, locale, hud_scale) {
                *restart = true;
            }
            // Stick et boutons tactiles : seulement si l'écran est tactile
            // (roadmap v2 1.1 — un desktop à la souris n'a rien à en faire) et
            // hors pause (roadmap v2 1.5).
            if touch_ui && mobile.any() && !paused {
                // Doigts suivis un par un par `lib.rs` (`tracked`, roadmap v2
                // 5.1) : l'overlay dessine l'état, il ne l'écrase pas.
                mobile_overlay(ctx, area, mobile, input_state, hud_scale, touch_ui, 1.0);
                // Vaincu : le bouton de saut passe à l'allié suivant (roadmap
                // v2 1.9), sur front montant comme la touche clavier.
                let jump_held = input_state.buttons.contains(&jump_button);
                if defeated && jump_held && !*jump_touch_was_held {
                    actions.cycle_spectate = true;
                }
                *jump_touch_was_held = jump_held;
            } else {
                input_state.joy = (0.0, 0.0);
                input_state.touch_thrust = 0.0;
                input_state.touch_turn = 0.0;
                input_state.touch_look = (0.0, 0.0);
                input_state.buttons.clear();
                input_state.touch_stick = None;
                input_state.touch_zones = None;
                *jump_touch_was_held = false;
            }
            // ⏸ / 🔇 / Carte / ? : `top` a déjà été calculé plus haut (avant
            // `boss_health_bar`, qui a besoin de `top.rect.left()`) — sans
            // clavier, ni Échap, ni M, ni F1 ; utiles à la souris aussi, donc
            // pour toute scène (roadmap v2 1.1). Au-dessus de la carte quand
            // elle est ouverte.
            if top.pause {
                actions.toggle_pause = true;
            }
            if top.map {
                *map_open_ref = !*map_open_ref;
            }
            if top.help {
                *help_open = !*help_open;
                if *help_open {
                    *settings_open = false;
                }
            }
            if top.pads {
                *gamepads_open = !*gamepads_open;
            }
            if *gamepads_open {
                windows::gamepads_window(
                    ctx,
                    gamepads_open,
                    locale,
                    gamepad_hud,
                    scene.platformer.is_some_and(|p| p.coop),
                    &mut actions.swap_gamepads,
                );
            }
            if top.mute {
                settings.muted = !settings.muted;
                settings.save();
                actions.muted = Some(settings.muted);
            }
            // Pastille réseau permanente + bannière d'événement (roadmap 2.2).
            let net_label = match (net_kind, net_rtt_ms) {
                (0, Some(ms)) => crate::app::locale::net_online_with_rtt(locale, ms),
                (0, None) => crate::app::locale::net_online(locale).to_string(),
                (1, _) => crate::app::locale::net_connecting(locale).to_string(),
                _ => crate::app::locale::net_offline(locale).to_string(),
            };
            if !arcade {
                net_status_pill(ctx, area, net_kind, &net_label, hud_scale, top.rect.left());
            }
            if let Some((text, alpha)) = &net_banner {
                net_event_banner(ctx, area, text, *alpha, hud_scale);
            }
            // La fenêtre 🌐 (adresse + pseudo) a disparu du mode Player
            // (roadmap v2 1.4) : l'écran d'accueil et « Menu principal » la
            // remplacent ; l'éditeur garde sa fenêtre Multijoueur complète.
            // Classement déplié tant que Tab est maintenue (roadmap v2 1.6).
            if roster_held {
                roster_overlay(
                    ctx,
                    area,
                    roster,
                    mp_name,
                    kills,
                    locale,
                    settings.colorblind,
                );
            }
            if *settings_open {
                windows::player_settings_window(ctx, settings_open, settings, &mut actions, locale);
            }
            // Aide en jeu (F1 / « ? », roadmap 5.5) et journal de crash — ce
            // dernier n'était câblé que dans l'éditeur : un plantage en mode
            // joueur restait muet. Section « Tactile » sur le même critère que
            // le stick (roadmap v2 1.1).
            windows::help_window(
                ctx,
                help_open,
                locale,
                touch_ui && mobile.any(),
                scene.ability_bar,
            );
            windows::crash_log_window(ctx, crash_open, crash_log_text, crash_confirm, locale);
            // Carte (Phase carte plein écran) : mini-carte permanente en coin,
            // remplacée par la carte plein écran pendant que `M` la garde ouverte
            // (jamais les deux à la fois, cf. doc de `player_map_overlay`).
            if map_open {
                // Fond sur tout l'écran ; le bouton ✖ (roadmap v2 5.3) et les
                // boutons du haut (au-dessus, `Order::Tooltip`) la ferment.
                if player_map_overlay(ctx, screen, minimap, locale, touch_ui, map_zoom, map_pan) {
                    *map_open_ref = false;
                }
            } else if !arcade {
                player_corner_minimap(ctx, area, minimap, hud_scale);
            }
            let values = HudWidgetValues {
                health: hud_health.unwrap_or(1.0),
                score,
                kills,
                wave,
                deaths,
                run_time,
                hud_texts,
            };
            actions.hud_clicks = hud_widgets(ctx, area, scene, &values, hud_image_cache);
        });
        self.winit_state
            .handle_platform_output(window, output.platform_output.clone());
        (output, actions)
    }

    /// Transmet l'événement à egui. Retourne `true` si egui l'a consommé.
    pub fn on_window_event(&mut self, window: &Window, event: &winit::event::WindowEvent) -> bool {
        self.winit_state.on_window_event(window, event).consumed
    }

    /// Construit l'UI (mutant la scène et la sélection) et renvoie la sortie egui à peindre.
    #[allow(clippy::too_many_arguments)] // états distincts à muter
    pub fn run(
        &mut self,
        window: &Window,
        scene: &mut Scene,
        selection: &mut Option<usize>,
        selected: &mut Vec<usize>,
        selected_light: &mut Option<usize>,
        playing: &mut bool,
        paused: &mut bool,
        // Multiplicateur du temps simulé — voir `AppState::time_scale`.
        time_scale: &mut f32,
        gizmo_mode: &mut GizmoMode,
        input_state: &mut crate::app::PlayerInput,
        device_preview: &mut bool,
        device_portrait: &mut bool,
        view_rect: &mut (f32, f32, f32, f32),
        hud_health: Option<f32>,
        damage_flash: f32,
        ally_down_flash: f32,
        ally_marker: Option<(glam::Mat4, glam::Vec3)>,
        palier_flash: f32,
        palier_level: u32,
        game_time: Option<f32>,
        score: u32,
        lost: bool,
        won: bool,
        wave: u32,
        deaths: u32,
        run_time: f32,
        hud_texts: &std::collections::HashMap<String, String>,
        status: StatusInfo,
        net_status: &str,
        net_connected: bool,
        chat_messages: &[crate::app::network_client::ChatLine],
        has_firebase_account: bool,
        leaderboard: &[crate::app::network_client::LeaderboardLine],
        online_players: &[String],
        weapon_label: &str,
        ability: Option<crate::app::ability_hud::AbilityHud>,
        view_proj: glam::Mat4,
        world_labels: &[crate::app::world_labels::WorldLabel],
        defeated: bool,
        death_cause: Option<crate::net::protocol::DeathCause>,
        kills: u32,
        assists: u32,
        weapon_inventory: &[(&str, [f32; 3])],
        selected_weapon: usize,
        item_inventory: &[(crate::scene::ItemKind, u32)],
        roster: &[RosterEntry],
        round_summary: Option<&[crate::net::protocol::RoundPlayerSummary]>,
        round_summary_won: bool,
        round_contract_label: Option<&str>,
        wave_banner_flash: f32,
        wave_banner_wave: u32,
        minimap: &crate::app::MinimapData,
        locale: crate::app::locale::Locale,
        // Modale « modifications non sauvegardées » à afficher (cf. `AppState::confirm_quit`).
        confirm_quit: bool,
        // Sprint 4 : un projet est ouvert (cf. `AppState::current_project`).
        has_project: bool,
        // Modale de fermeture de projet à afficher (cf. `AppState::confirm_close_project`).
        confirm_close_project: bool,
        // Autosave à proposer en restauration (Sprint 6, `AppState::pending_autosave_recovery`).
        pending_autosave_recovery: Option<&std::path::Path>,
        // Raccourci de fichier reçu au clavier (`AppState::pending_shortcut`).
        shortcut: Option<crate::app::EditorShortcut>,
        spectating: Option<&str>,
        // Écran d'accueil de l'éditeur à afficher (`AppState::editor_welcome_pending`,
        // roadmap post-audit UX v2 2026-09-04, 3.1).
        editor_welcome: &mut bool,
    ) -> (egui::FullOutput, UiActions) {
        let raw_input = self.winit_state.take_egui_input(window);
        // Échelle de l'interface (Paramètres › Accessibilité, roadmap 5.3).
        self.ctx
            .set_zoom_factor(self.settings.ui_scale.clamp(0.6, 2.0));
        let mut actions = UiActions::default();
        // Cmd+Maj+S / Cmd+O / Cmd+N (roadmap post-audit UX 2026-09-04, 1.1) :
        // même code que les entrées du menu Fichier correspondantes.
        match shortcut {
            Some(crate::app::EditorShortcut::SaveAs) => {
                menus::dialog_save_as(&mut self.file_dialogs, status.suggested_save_name)
            }
            Some(crate::app::EditorShortcut::Open) => {
                menus::dialog_open(&mut self.file_dialogs, &mut actions)
            }
            Some(crate::app::EditorShortcut::NewProject) => {
                self.panels.new_project_wizard = true;
            }
            None => {}
        }
        // Sélecteurs de fichiers refermés depuis la frame précédente (roadmap
        // post-audit UX v2 2026-09-04, 6.1) : leur réponse devient l'action ou
        // la mutation qu'un sélecteur bloquant produisait autrefois sur place.
        for (target, path) in self.file_dialogs.poll() {
            if let Some(path) = path {
                apply_dialog_result(
                    target,
                    path,
                    scene,
                    &mut actions,
                    &mut self.export,
                    &mut self.panels,
                );
            }
        }
        // Réglages de vue persistés (grille, aimantation, outil, vue de debug —
        // roadmap 6.4) : une écriture par changement, pas par frame.
        let view_now = crate::app::settings::EditorView {
            grid: status.grid,
            snap: status.snap,
            gizmo: *gizmo_mode,
            debug_view: status.debug_view,
        };
        if view_now != self.settings.editor_view {
            self.settings.editor_view = view_now;
            self.settings.save();
        }

        // Sprint 7 : lu avant les emprunts `&mut self.<champ>` ci-dessous (des
        // méthodes `&self` sur des champs disjoints n'évitent pas un conflit
        // d'emprunt une fois que `self` est fragmenté en `&mut` locaux).
        let local_server_running = self.local_server_is_running();
        let local_server_pid = self.local_server_pid();
        let local_server_addr = self.local_server_address().map(str::to_string);
        let export = &mut self.export;
        let hier_filter = &mut self.hier_filter;
        let hier_new_group = &mut self.hier_new_group;
        let hier_rename = &mut self.hier_rename;
        let panels = &mut self.panels;
        let settings = &mut self.settings;
        let ai_prompt = &mut self.ai_prompt;
        let ai_scene_prompt = &mut self.ai_scene_prompt;
        let ai_scene_replace = &mut self.ai_scene_replace;
        let ai_history = &mut self.ai_history;
        let mp_server_url = &mut self.mp_server_url;
        let mp_name = &mut self.mp_name;
        let mp_class = &mut self.mp_class;
        let mp_email = &mut self.mp_email;
        let mp_password = &mut self.mp_password;
        let mp_lobby_code = &mut self.mp_lobby_code;
        let mp_room_code = &mut self.mp_room_code;
        let mp_objective = &mut self.mp_objective;
        let mp_chat_input = &mut self.mp_chat_input;
        let console_input = &mut self.console_input;
        let hud_preview = &mut self.hud_preview;
        let hud_image_cache = &mut self.hud_image_cache;
        let hud_widget_new_id = &mut self.hud_widget_new_id;
        let crash_log_text = &mut self.crash_log_text;
        let file_dialogs = &mut self.file_dialogs;
        self.toasts.pump(panels.console);
        let toasts = &mut self.toasts;
        let pending_switch_label = self.pending_switch.as_ref().map(|s| s.label());
        let output = self.ctx.run_ui(raw_input, |ui| {
            build_ui(
                ui,
                scene,
                selection,
                selected,
                selected_light,
                playing,
                paused,
                time_scale,
                gizmo_mode,
                input_state,
                device_preview,
                device_portrait,
                view_rect,
                hud_health,
                damage_flash,
                ally_down_flash,
                ally_marker,
                palier_flash,
                palier_level,
                game_time,
                score,
                lost,
                won,
                wave,
                deaths,
                run_time,
                hud_texts,
                &status,
                export,
                hier_filter,
                hier_new_group,
                hier_rename,
                panels,
                settings,
                ai_prompt,
                ai_scene_prompt,
                ai_scene_replace,
                ai_history,
                mp_server_url,
                mp_name,
                mp_class,
                mp_email,
                mp_password,
                mp_lobby_code,
                mp_room_code,
                mp_objective,
                mp_chat_input,
                console_input,
                net_status,
                net_connected,
                chat_messages,
                has_firebase_account,
                leaderboard,
                online_players,
                weapon_label,
                ability,
                view_proj,
                world_labels,
                defeated,
                death_cause,
                kills,
                assists,
                weapon_inventory,
                selected_weapon,
                item_inventory,
                roster,
                round_summary,
                round_summary_won,
                round_contract_label,
                wave_banner_flash,
                wave_banner_wave,
                minimap,
                hud_preview,
                hud_image_cache,
                hud_widget_new_id,
                crash_log_text,
                &mut actions,
                locale,
                confirm_quit,
                has_project,
                confirm_close_project,
                pending_autosave_recovery,
                local_server_running,
                local_server_pid,
                local_server_addr.clone(),
                toasts,
                pending_switch_label,
                spectating,
                editor_welcome,
                file_dialogs,
            );
        });
        // Disposition egui écrite périodiquement (roadmap 6.4), cf.
        // `LAYOUT_SAVE_INTERVAL`.
        if self.last_layout_save.elapsed() >= LAYOUT_SAVE_INTERVAL {
            self.save_layout();
        }
        // « Retirer de la liste » d'un projet récent introuvable (roadmap 3.8) :
        // traité ici, après l'UI, parce que le menu emprunte `settings` en
        // lecture pendant la construction.
        if let Some(path) = actions.forget_recent_project.take() {
            self.settings.forget_recent_project(&path);
        }

        // Rafraîchissement automatique du chat de salon (Sprint F-12) : tant que
        // la fenêtre Multijoueur reste ouverte, un salon renseigné et Firebase
        // configuré, pas besoin de cliquer « Rafraîchir » pour voir les nouveaux
        // messages. Ne prend jamais le pas sur un rafraîchissement explicite déjà
        // déclenché ce frame par un clic — on note juste l'horodatage dans ce cas,
        // pour ne pas redéclencher un auto-refresh juste après.
        if actions.refresh_chat.is_some() {
            self.mp_last_chat_refresh = Some(crate::time_compat::Instant::now());
        } else if self.panels.multiplayer
            && !self.mp_lobby_code.trim().is_empty()
            && !self.settings.firebase_api_key.trim().is_empty()
            && !self.settings.firebase_database_url.trim().is_empty()
        {
            let now = crate::time_compat::Instant::now();
            let due = self
                .mp_last_chat_refresh
                .is_none_or(|last| now.duration_since(last) >= AUTO_CHAT_REFRESH_INTERVAL);
            if due {
                actions.refresh_chat = Some(self.mp_lobby_code.clone());
                self.mp_last_chat_refresh = Some(now);
            }
        }

        // Rafraîchissement automatique de la liste de présence (Phase L
        // Sprint 1, `sprint2audijeu0718.md`) : même politique que le chat
        // ci-dessus — inutile hors de la fenêtre Multijoueur, personne ne la
        // regarde.
        if actions.refresh_online_players {
            self.mp_last_presence_refresh = Some(crate::time_compat::Instant::now());
        } else if self.panels.multiplayer
            && !self.settings.firebase_api_key.trim().is_empty()
            && !self.settings.firebase_database_url.trim().is_empty()
        {
            let now = crate::time_compat::Instant::now();
            let due = self
                .mp_last_presence_refresh
                .is_none_or(|last| now.duration_since(last) >= AUTO_PRESENCE_REFRESH_INTERVAL);
            if due {
                actions.refresh_online_players = true;
                self.mp_last_presence_refresh = Some(now);
            }
        }

        // Heartbeat de présence (correction du 18 juillet 2026, audit Phase L
        // Sprint 1) : **indépendant** de la fenêtre Multijoueur — contrairement
        // au rafraîchissement de la liste ci-dessus, un heartbeat qui
        // s'arrêterait à la fermeture de cette fenêtre ferait disparaître un
        // joueur toujours en partie de la liste des autres après
        // `PRESENCE_TIMEOUT_MS` (`net::firebase`, 15 s). Tourne tant qu'un
        // compte est connecté et Firebase configuré, quelle que soit la
        // fenêtre ouverte — `request_presence_heartbeat` reste un no-op sans
        // compte, `has_firebase_account` évite juste de spawn un thread pour
        // rien en attendant.
        if actions.presence_heartbeat {
            self.mp_last_presence_heartbeat = Some(crate::time_compat::Instant::now());
        } else if has_firebase_account
            && !self.settings.firebase_api_key.trim().is_empty()
            && !self.settings.firebase_database_url.trim().is_empty()
        {
            let now = crate::time_compat::Instant::now();
            let due = self
                .mp_last_presence_heartbeat
                .is_none_or(|last| now.duration_since(last) >= AUTO_PRESENCE_REFRESH_INTERVAL);
            if due {
                actions.presence_heartbeat = true;
                self.mp_last_presence_heartbeat = Some(now);
            }
        }

        self.winit_state
            .handle_platform_output(window, output.platform_output.clone());
        // Fenêtres ouvertes mémorisées (roadmap 5.4).
        self.sync_open_windows();
        (output, actions)
    }

    /// Peint l'UI egui dans `view`. Renvoie d'éventuels command buffers à soumettre avant l'encodeur.
    pub fn paint(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size_in_pixels: [u32; 2],
        output: egui::FullOutput,
    ) -> Vec<wgpu::CommandBuffer> {
        let ppp = output.pixels_per_point;
        for (id, delta) in &output.textures_delta.set {
            self.renderer.update_texture(device, queue, *id, delta);
        }
        let primitives = self.ctx.tessellate(output.shapes, ppp);
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels,
            pixels_per_point: ppp,
        };
        let cmds = self
            .renderer
            .update_buffers(device, queue, encoder, &primitives, &screen);

        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                })
                .forget_lifetime();
            self.renderer.render(&mut pass, &primitives, &screen);
        }

        for id in &output.textures_delta.free {
            self.renderer.free_texture(id);
        }
        cmds
    }
}

#[allow(clippy::too_many_arguments)] // panneau d'UI : chaque paramètre est un état distinct à muter
fn build_ui(
    root: &mut egui::Ui,
    scene: &mut Scene,
    selection: &mut Option<usize>,
    selected: &mut Vec<usize>,
    selected_light: &mut Option<usize>,
    playing: &mut bool,
    paused: &mut bool,
    time_scale: &mut f32,
    gizmo_mode: &mut GizmoMode,
    input_state: &mut crate::app::PlayerInput,
    device_preview: &mut bool,
    device_portrait: &mut bool,
    view_rect: &mut (f32, f32, f32, f32),
    hud_health: Option<f32>,
    damage_flash: f32,
    ally_down_flash: f32,
    ally_marker: Option<(glam::Mat4, glam::Vec3)>,
    palier_flash: f32,
    palier_level: u32,
    game_time: Option<f32>,
    score: u32,
    lost: bool,
    won: bool,
    wave: u32,
    deaths: u32,
    run_time: f32,
    hud_texts: &std::collections::HashMap<String, String>,
    status: &StatusInfo,
    export: &mut export::ExportPanel,
    hier_filter: &mut String,
    hier_new_group: &mut String,
    hier_rename: &mut Option<(usize, String)>,
    panels: &mut Panels,
    settings: &mut crate::app::settings::Settings,
    ai_prompt: &mut String,
    ai_scene_prompt: &mut String,
    ai_scene_replace: &mut bool,
    ai_history: &mut Vec<String>,
    mp_server_url: &mut String,
    mp_name: &mut String,
    mp_class: &mut crate::app::multiplayer::PlayerClass,
    mp_email: &mut String,
    mp_password: &mut String,
    mp_lobby_code: &mut String,
    mp_room_code: &mut String,
    mp_objective: &mut crate::app::multiplayer::RoundObjective,
    mp_chat_input: &mut String,
    console_input: &mut String,
    net_status: &str,
    net_connected: bool,
    chat_messages: &[crate::app::network_client::ChatLine],
    has_firebase_account: bool,
    leaderboard: &[crate::app::network_client::LeaderboardLine],
    online_players: &[String],
    weapon_label: &str,
    ability: Option<crate::app::ability_hud::AbilityHud>,
    view_proj: glam::Mat4,
    world_labels: &[crate::app::world_labels::WorldLabel],
    defeated: bool,
    death_cause: Option<crate::net::protocol::DeathCause>,
    kills: u32,
    assists: u32,
    weapon_inventory: &[(&str, [f32; 3])],
    selected_weapon: usize,
    item_inventory: &[(crate::scene::ItemKind, u32)],
    roster: &[RosterEntry],
    round_summary: Option<&[crate::net::protocol::RoundPlayerSummary]>,
    round_summary_won: bool,
    round_contract_label: Option<&str>,
    wave_banner_flash: f32,
    wave_banner_wave: u32,
    minimap: &crate::app::MinimapData,
    hud_preview: &mut HudPreview,
    hud_image_cache: &mut HudImageCache,
    hud_widget_new_id: &mut String,
    crash_log_text: &mut Option<String>,
    actions: &mut UiActions,
    locale: crate::app::locale::Locale,
    confirm_quit: bool,
    // Sprint 4 : un projet (pas seulement une scène) est actuellement ouvert
    // — grise/dégrise « Fermer le projet », « Dupliquer », « Révéler dans le
    // Finder ».
    has_project: bool,
    // Confirmation de fermeture de projet en attente (`AppState::confirm_close_project`).
    confirm_close_project: bool,
    // Autosave à proposer en restauration (Sprint 6, `AppState::pending_autosave_recovery`).
    pending_autosave_recovery: Option<&std::path::Path>,
    // Serveur local lancé depuis la fenêtre Multijoueur (Sprint 7).
    local_server_running: bool,
    local_server_pid: Option<u32>,
    local_server_addr: Option<String>,
    toasts: &mut toasts::Toasts,
    // Changement de scène en attente derrière la modale (`SceneSwitch::label`).
    pending_switch_label: Option<&'static str>,
    // Allié suivi en caméra spectateur (roadmap 5.6).
    spectating: Option<&str>,
    // Écran d'accueil sans projet (roadmap post-audit UX v2 2026-09-04, 3.1).
    editor_welcome: &mut bool,
    // Sélecteurs de fichiers asynchrones (roadmap 6.1).
    dialogs: &mut FileDialogs,
) {
    // Fenêtre « Paramètres » (clé API DeepSeek…).
    settings_window(root.ctx(), panels, settings, actions);
    // Écran d'accueil de l'éditeur (roadmap 3.1) : au premier lancement, ou
    // quand aucun projet n'a été rouvert — les portes d'entrée en clair plutôt
    // qu'un hameau muet et un sous-sous-menu à découvrir.
    if *editor_welcome && windows::editor_welcome_window(root.ctx(), settings, actions) {
        *editor_welcome = false;
    }
    // Menu contextuel de la vue 3D (clic droit, roadmap 5.4).
    if status.context_menu_request {
        panels.context_menu = root.ctx().pointer_latest_pos();
    }
    if let Some(pos) = panels.context_menu {
        let has_selection = selection.is_some();
        let mut close = false;
        let resp = egui::Area::new(egui::Id::new("viewport-context-menu"))
            .fixed_pos(pos)
            .order(egui::Order::Foreground)
            .show(root.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(180.0);
                    if ui
                        .add_enabled(
                            has_selection,
                            egui::Button::new("⌖  Cadrer la sélection (F)"),
                        )
                        .clicked()
                    {
                        actions.frame_selected = true;
                        close = true;
                    }
                    if ui
                        .add_enabled(has_selection, egui::Button::new("⧉  Dupliquer (Cmd+D)"))
                        .clicked()
                    {
                        actions.duplicate = true;
                        close = true;
                    }
                    if ui
                        .add_enabled(has_selection, egui::Button::new("🗑  Supprimer (Suppr)"))
                        .clicked()
                    {
                        actions.delete = *selection;
                        close = true;
                    }
                    ui.separator();
                    for (label, kind) in [
                        ("🧊  Ajouter un cube", MeshKind::Cube),
                        ("⚪  Ajouter une sphère", MeshKind::Sphere),
                        ("▭  Ajouter un plan", MeshKind::Plane),
                    ] {
                        if ui.button(label).clicked() {
                            actions.add = Some(kind);
                            close = true;
                        }
                    }
                });
            });
        // Fermé par un choix, un clic ailleurs ou Échap.
        let clicked_outside = root.ctx().input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !resp.response.rect.contains(p))
        });
        if close || clicked_outside || root.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            panels.context_menu = None;
        }
    }
    // Aide en jeu (F1, roadmap 5.5) — en Play depuis l'éditeur.
    if *playing {
        windows::help_window(
            root.ctx(),
            &mut panels.help,
            locale,
            false,
            scene.ability_bar,
        );
    } else {
        panels.help = false;
    }
    // Éditeur de script dédié (roadmap post-audit UX 2026-09-04, 5.2).
    windows::script_editor_window(
        root.ctx(),
        &mut panels.script_editor,
        scene,
        *selection,
        status.script_errors,
    );
    // Fenêtre « 👁 Aperçu HUD » : prévisualiser les overlays de jeu en Édition.
    hud_preview_window(root.ctx(), hud_preview);
    // Fenêtre « 🧩 Widgets HUD » : ajouter/éditer les widgets déclaratifs de la scène.
    windows::hud_widgets_window(root.ctx(), panels, scene, hud_widget_new_id);
    // Fenêtre « 🩹 Journal de crash » (Sprint 113) : écran volontaire de consultation.
    // L'éditeur reste en français, quelle que soit la langue de jeu choisie.
    windows::crash_log_window(
        root.ctx(),
        &mut panels.crash_log,
        crash_log_text,
        &mut panels.crash_log_confirm_delete,
        crate::app::locale::Locale::Fr,
    );
    // Fenêtre « Multijoueur » (connexion à un serveur RusteeGear).
    multiplayer_window(
        root.ctx(),
        panels,
        mp_server_url,
        mp_name,
        mp_class,
        mp_email,
        mp_password,
        mp_lobby_code,
        mp_room_code,
        mp_objective,
        mp_chat_input,
        settings,
        net_status,
        net_connected,
        chat_messages,
        has_firebase_account,
        leaderboard,
        online_players,
        actions,
        local_server_running,
        local_server_pid,
        local_server_addr.as_deref(),
    );
    // Fenêtre « Générer une scène (IA) ».
    ai_scene_window(
        root.ctx(),
        panels,
        settings,
        ai_scene_prompt,
        ai_scene_replace,
        ai_history,
        status,
        actions,
    );
    // Fenêtre « Nouveau projet » guidée (Sprint 113d).
    windows::new_project_wizard_window(root.ctx(), panels, settings, actions, dialogs);
    // Fenêtre « Ajouter un objet » simplifiée (Sprint 113d).
    windows::add_object_cards_window(root.ctx(), panels, scene, actions);
    optimize_window(root.ctx(), panels, scene, actions);
    asset_browser_window(root.ctx(), panels, scene, *selection, actions);
    scripts_window(root.ctx(), panels, scene, selection, selected);
    // Complément prefabs : popup de validation après création + confirmation avant
    // suppression (demande utilisateur — un aller-retour explicite pour les deux,
    // pas une action silencieuse).
    windows::prefab_feedback_popup(root.ctx(), panels);
    windows::prefab_delete_confirm_popup(root.ctx(), panels, actions);
    // Suppression de groupe et optimisations destructives : confirmation
    // avec le compte exact (roadmap post-audit UX v2 2026-09-04, 3.7).
    if let Some(name) = actions.request_delete_group.take() {
        panels.group_pending_delete = Some(name);
    }
    windows::group_delete_confirm_popup(root.ctx(), panels, scene, actions);
    windows::optimize_confirm_popup(root.ctx(), panels, actions);

    // Fenêtre flottante « 📦 Compiler & exporter ».
    export.ui(root.ctx(), scene, settings, dialogs);
    // Fenêtres des menus « Aide » et « Outils » (raccourcis, diagnostic, console, profiler, qualité APK).
    tool_windows(
        root.ctx(),
        panels,
        scene,
        export,
        status,
        console_input,
        minimap,
        actions,
    );

    // Bandeau d'état (bas) : FPS, nombre d'objets, mode, backend GPU.
    egui::Panel::bottom("status_bar").show_inside(root, |ui| {
        ui.horizontal(|ui| {
            ui.label(format!("⏱ {:.0} FPS", status.fps));
            ui.separator();
            ui.label(format!("🧊 {} objets", scene.objects.len()));
            ui.separator();
            ui.label(match (*playing, *paused) {
                (true, true) => "⏸ Pause",
                (true, false) => "▶ Play",
                _ => "✎ Edit",
            });
            ui.separator();
            ui.label(format!("GPU : {}", status.backend));
            ui.separator();
            // Projet / fichier / état « modifié » (roadmap post-audit UX
            // 2026-09-04, 1.4) : ce que « Enregistrer » va écrire, et si c'est
            // nécessaire — avant, rien de tout cela n'était visible.
            // Sans fichier lié : « Sans titre », jamais un nom de fichier qui
            // n'existe pas (roadmap post-audit UX v2 2026-09-04, 3.1/3.2).
            let file = scene_display_name(status.save_target);
            let dirty = if status.scene_dirty { " •" } else { "" };
            let label = match status.project_name {
                Some(name) => format!("📁 {name} · {file}{dirty}"),
                None => format!("📄 {file}{dirty} (sans projet)"),
            };
            ui.label(label).on_hover_text(match (status.save_target, status.scene_dirty) {
                (Some(target), true) => {
                    format!("Modifications non sauvegardées — Cmd+S enregistre dans\n{target}")
                }
                (Some(target), false) => format!("Enregistré — Cmd+S écrit dans\n{target}"),
                (None, true) => {
                    "Modifications non sauvegardées — Cmd+S ouvre « Enregistrer sous… »".to_string()
                }
                (None, false) => "Scène sans fichier — Cmd+S ouvre « Enregistrer sous… »".to_string(),
            });
            // Tâche de fond (ouverture/duplication de projet, import glTF —
            // roadmap post-audit UX v2 2026-09-04, 6.1/6.2) : avant, la
            // fenêtre se figeait sans un mot le temps de l'opération.
            if let Some(busy) = &status.busy {
                ui.separator();
                ui.spinner();
                ui.label(busy);
            }
            // Dernière sauvegarde automatique réussie, discrète (roadmap 6.2) —
            // avant, l'autosave tournait sans aucune trace à l'écran.
            if let Some(age) = status.autosave_age_secs {
                ui.separator();
                ui.weak(format!("💾 auto {}", human_age(age)))
                    .on_hover_text(
                        "Sauvegarde automatique (toutes les 2 min quand la scène est modifiée), \
                         proposée en restauration au prochain lancement si besoin",
                    );
            }
            // Erreurs non vues depuis la dernière ouverture de la Console
            // (roadmap post-audit UX 2026-09-04, 1.2).
            if toasts.unseen_errors > 0 {
                ui.separator();
                let n = toasts.unseen_errors;
                let txt = egui::RichText::new(format!("⛔ {n}"))
                    .color(egui::Color32::from_rgb(240, 115, 106));
                if ui
                    .button(txt)
                    .on_hover_text(format!(
                        "{n} erreur(s) depuis la dernière ouverture de la Console — cliquer pour l'ouvrir"
                    ))
                    .clicked()
                {
                    panels.console = true;
                }
            }
        });
    });

    // Ouverture/duplication de projet en cours (roadmap 6.1) : menus,
    // barre d'outils, hiérarchie et inspecteur grisés jusqu'au résultat — la
    // scène va être remplacée, une édition maintenant serait perdue. La barre
    // d'état ci-dessus reste lisible (elle porte l'indicateur).
    if status.busy_blocks_ui() {
        root.disable();
    }

    // --- Barre de menus (style application de bureau) ---
    egui::Panel::top("menubar").show_inside(root, |ui| {
        ui.horizontal(|ui| {
            menu_fichier(
                ui,
                export,
                actions,
                dialogs,
                has_project,
                settings.recent_projects_with_status(),
                status.suggested_save_name,
                *playing,
            );
            menu_edition(ui, selection, status, actions);
            menu_ajouter(ui, scene, *selection, actions, dialogs);
            menu_outils(ui, gizmo_mode, export, panels, actions);
            menu_aide(ui, panels);
        });
    });
    // Ouverture différée de la fenêtre « Générer une scène (IA) » (demandée par le menu).
    if actions.open_ai_scene {
        panels.ai_scene = true;
    }
    // Ouverture différée des fenêtres du Sprint 113d (assistants pour non-développeur).
    if actions.open_new_project_wizard {
        panels.new_project_wizard = true;
    }
    if actions.open_add_object_cards {
        panels.add_object_cards = true;
    }
    // « Run Device » (toolbar) : build Android + installation sur le téléphone branché.
    if actions.run_device {
        export.run_on_device(scene, settings);
    }
    // « Paramètres projet » (menu Fichier) : ouvre aussi la fenêtre Paramètres.
    if actions.open_settings {
        panels.settings = true;
    }

    toolbar(
        root,
        playing,
        paused,
        time_scale,
        gizmo_mode,
        selection,
        selected,
        device_preview,
        device_portrait,
        hud_preview,
        panels,
        scene,
        status,
        export,
        actions,
    );

    // Mode « focus jeu » : en aperçu mobile, on masque les panneaux latéraux pour
    // laisser toute la place au téléphone (la toolbar reste pour quitter l'aperçu).
    let show_panels = !*device_preview;

    if show_panels {
        egui::Panel::left("hierarchy")
            .default_size(200.0)
            .show_inside(root, |ui| {
                hierarchy_panel(
                    ui,
                    scene,
                    selection,
                    selected,
                    selected_light,
                    hier_filter,
                    hier_new_group,
                    hier_rename,
                    status.script_errors,
                    actions,
                );
            });
    }

    if show_panels {
        inspector_panel(
            root, scene, selection, status, panels, settings, ai_prompt, *playing, actions, dialogs,
        );
    }

    let (play_rect, hud_scale) = play_area_and_in_game_hud(
        root,
        view_rect,
        device_preview,
        device_portrait,
        settings,
        playing,
        damage_flash,
        ally_down_flash,
        ally_marker,
        palier_flash,
        palier_level,
        hud_health,
        scene,
        panels,
        wave,
        locale,
        weapon_label,
        ability,
        view_proj,
        world_labels,
        kills,
        assists,
        roster,
        weapon_inventory,
        selected_weapon,
        item_inventory,
        actions,
        hud_preview,
    );

    if *playing {
        play_overlays(
            root,
            scene,
            panels,
            play_rect,
            minimap,
            locale,
            hud_scale,
            game_time,
            score,
            round_summary,
            round_summary_won,
            round_contract_label,
            lost,
            defeated,
            death_cause,
            wave_banner_flash,
            wave_banner_wave,
            spectating,
            &crate::app::input::key_label(&settings.keyboard.jump),
        );
    }
    end_of_round_and_hud_widgets(
        root,
        scene,
        playing,
        input_state,
        won,
        lost,
        round_summary,
        round_summary_won,
        play_rect,
        locale,
        hud_scale,
        hud_preview,
        hud_health,
        score,
        kills,
        wave,
        deaths,
        run_time,
        hud_texts,
        hud_image_cache,
        actions,
        settings.mouse_sensitivity,
    );

    // Résumé lisible de l'autosave (« il y a 2 h · 994 objets ») plutôt qu'un
    // chemin brut — calculé une fois, le fichier peut peser plusieurs Mo.
    let autosave_summary = pending_autosave_recovery.map(|path| {
        if panels.autosave_summary.as_ref().map(|(p, _)| p.as_path()) != Some(path) {
            panels.autosave_summary = Some((path.to_path_buf(), describe_autosave(path)));
        }
        panels
            .autosave_summary
            .as_ref()
            .map(|(_, s)| s.clone())
            .unwrap_or_default()
    });
    if pending_autosave_recovery.is_none() {
        panels.autosave_fallback = false;
    }
    confirmation_modals(
        root,
        confirm_quit,
        confirm_close_project,
        pending_autosave_recovery,
        autosave_summary.as_deref(),
        panels.autosave_fallback,
        pending_switch_label,
        &mut panels.open_error,
        actions,
    );

    // Toasts par-dessus tout, au-dessus de la barre d'état (~26 pt).
    toasts.show(root.ctx(), 26.0);

    // Les actions (add/delete/duplicate/undo/redo) sont appliquées par AppState
    // après cette frame, afin de passer par l'historique.
}

/// Zone de jeu (rectangle central après panneaux, base de l'aperçu mobile),
/// cadre téléphone, et HUD affiché dans cette zone (vignette de dégâts,
/// bannières allié/palier, barre de vie, widgets HUD persistés ou aperçu) —
/// extrait de build_ui (roadmap post-audit 2026-08-29, item 2.1, lot 6,
/// dernier morceau du corps de build_ui). Retourne `play_rect`/`hud_scale`,
/// réutilisés par les appels suivants dans build_ui (play_overlays,
/// end_of_round_and_hud_widgets) — signature complétée à partir des
/// erreurs de compilation.
#[allow(clippy::too_many_arguments)] // même style que build_ui : un paramètre par donnée affichée
fn play_area_and_in_game_hud(
    root: &mut egui::Ui,
    view_rect: &mut (f32, f32, f32, f32),
    device_preview: &mut bool,
    device_portrait: &mut bool,
    settings: &crate::app::settings::Settings,
    playing: &mut bool,
    damage_flash: f32,
    ally_down_flash: f32,
    ally_marker: Option<(glam::Mat4, glam::Vec3)>,
    palier_flash: f32,
    palier_level: u32,
    hud_health: Option<f32>,
    scene: &mut Scene,
    panels: &mut Panels,
    wave: u32,
    locale: crate::app::locale::Locale,
    weapon_label: &str,
    ability: Option<crate::app::ability_hud::AbilityHud>,
    view_proj: glam::Mat4,
    world_labels: &[crate::app::world_labels::WorldLabel],
    kills: u32,
    assists: u32,
    roster: &[RosterEntry],
    weapon_inventory: &[(&str, [f32; 3])],
    selected_weapon: usize,
    item_inventory: &[(crate::scene::ItemKind, u32)],
    actions: &mut UiActions,
    hud_preview: &mut HudPreview,
) -> (egui::Rect, f32) {
    // Région centrale 3D (ce qui reste après les panneaux) : base de l'aperçu mobile.
    let central = root.available_rect_before_wrap();
    let ppp = root.ctx().pixels_per_point();
    *view_rect = (
        central.left() * ppp,
        central.top() * ppp,
        central.width() * ppp,
        central.height() * ppp,
    );

    // Cadre « téléphone » + contrôles tactiles, confinés à la zone de jeu.
    let play_rect = play_area_rect(central, *device_preview, *device_portrait);
    let hud_scale = settings.hud_scale;
    if *device_preview {
        device_bezel(root.ctx(), play_rect);
        touch_feedback(root.ctx(), play_rect);
    }
    if *playing && damage_flash > 0.0 {
        damage_vignette(root.ctx(), play_rect, damage_flash);
    }
    if *playing && ally_down_flash > 0.0 {
        ally_down_banner(
            root.ctx(),
            play_rect,
            ally_down_flash,
            locale,
            hud_scale,
            ally_marker,
        );
    }
    if *playing && palier_flash > 0.0 {
        palier_banner(
            root.ctx(),
            play_rect,
            palier_flash,
            palier_level,
            locale,
            hud_scale,
        );
    }
    if let Some(h) = hud_health.or_else(|| scene.mobile.health_bar.then_some(1.0)) {
        health_bar(root.ctx(), play_rect, h, hud_scale, settings.colorblind);
    }
    if *playing && !panels.hud_hidden {
        world_health_labels(
            root.ctx(),
            play_rect,
            view_proj,
            world_labels,
            hud_scale,
            settings.colorblind,
        );
        // Décalages persistés (Scene::hud_layout) : pas de glisser pendant une
        // partie en cours (`draggable: false`) — le repositionnement se fait via
        // 👁 Aperçu HUD › 🖐 Repositionner, en Édition, ci-dessous. Le bloc
        // entier se masque d'un Select à la manette (`Panels::hud_hidden`) —
        // la vignette de dégâts et la barre de vie, au-dessus, jamais.
        wave_hud(root.ctx(), play_rect, scene, wave, locale, hud_scale);
        // Aperçu mobile de l'éditeur : pas de groupe ⏸/🔇/Carte/? dessiné ici
        // (propre à la boucle de jeu réelle, cf. l'autre appel ci-dessus) —
        // `play_rect.right()` en `buttons_left` équivaut à « aucune réservation ».
        for (row, &(boss_name, phase_label)) in hud::BOSSES.iter().enumerate() {
            boss_health_bar(
                root.ctx(),
                play_rect,
                scene,
                hud_scale,
                settings.colorblind,
                play_rect.right(),
                boss_name,
                phase_label,
                row,
            );
        }
        // Kit de capacités : la barre 1-2-3-4 remplace l'arme équipée
        // (cf. `hud::ability_bar`).
        if let Some(hud) = ability.filter(|_| scene.ability_bar) {
            ability_bar(root.ctx(), play_rect, &hud, locale, hud_scale);
        } else {
            weapon_hud(
                root.ctx(),
                play_rect,
                weapon_label,
                &mut scene.hud_layout.weapon_hud,
                false,
                locale,
                hud_scale,
            );
        }
        let kills_extra_offset =
            hud::boss_hud_extra_offset(play_rect, scene, hud_scale, play_rect.right());
        kills_hud(
            root.ctx(),
            play_rect,
            kills,
            assists,
            &mut scene.hud_layout.kills,
            false,
            locale,
            hud_scale,
            kills_extra_offset,
        );
        multiplayer_roster_panel(
            root.ctx(),
            play_rect,
            roster,
            &mut scene.hud_layout.roster,
            false,
            locale,
            settings.colorblind,
        );
        if scene_has_ranged_weapon(scene) {
            crosshair(
                root.ctx(),
                play_rect,
                &mut scene.hud_layout.crosshair,
                false,
                hud_scale,
            );
            weapon_inventory_panel(
                root.ctx(),
                play_rect,
                weapon_inventory,
                selected_weapon,
                &mut scene.hud_layout.weapon_inventory,
                false,
                actions,
                locale,
            );
        }
        item_inventory_panel(
            root.ctx(),
            play_rect,
            item_inventory,
            &mut scene.hud_layout.item_inventory,
            false,
            actions,
            locale,
        );
    } else if hud_preview.open {
        hud_preview_overlays(
            root.ctx(),
            play_rect,
            hud_preview,
            &mut scene.hud_layout,
            weapon_label,
            weapon_inventory,
            selected_weapon,
            actions,
            locale,
            hud_scale,
        );
    }

    (play_rect, hud_scale)
}

/// Panneau « Inspecteur » (propriétés de l'objet/lumière sélectionné,
/// éclairage de scène, ciel/brouillard) — extrait de `build_ui` (roadmap
/// post-audit 2026-08-29, item 2.1, lot 5) : le plus gros bloc restant de
/// `build_ui`, déplacé tel quel (même contenu, même ordre) dans sa propre
/// fonction. Signature complétée à partir des erreurs de compilation
/// (paramètres = exactement ce que ce bloc lisait/écrivait dans `build_ui`,
/// rien de plus).
#[allow(clippy::too_many_arguments)] // même style que build_ui : un paramètre par donnée affichée
fn inspector_panel(
    root: &mut egui::Ui,
    scene: &mut Scene,
    selection: &mut Option<usize>,
    status: &StatusInfo,
    panels: &mut Panels,
    settings: &mut crate::app::settings::Settings,
    ai_prompt: &mut String,
    playing: bool,
    actions: &mut UiActions,
    dialogs: &mut FileDialogs,
) {
    // Pendant Play, l'inspecteur reste éditable mais tout est écrasé au Stop
    // (retour au `play_snapshot`) : fond teinté + mention, comme Unity
    // (roadmap post-audit UX 2026-09-04, 1.6).
    let mut panel = egui::Panel::right("inspector").default_size(240.0);
    if playing {
        panel = panel.frame(
            egui::Frame::side_top_panel(root.style()).fill(egui::Color32::from_rgb(52, 40, 30)),
        );
    }
    panel
            .show_inside(root, |ui| {
                ui.heading("Inspecteur");
                if playing {
                    ui.colored_label(
                        egui::Color32::from_rgb(232, 118, 59),
                        "▶ Play : les modifications faites ici ne sont pas conservées après Stop.",
                    );
                }
                ui.separator();
                // Le contenu (scripts, matériau, audio, composants…) dépasse vite la
                // hauteur de la fenêtre : tout sauf le titre défile verticalement.
                egui::ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                ui.collapsing("🔆 Éclairage (scène)", |ui| {
                    let l = &mut scene.light;
                    ui.label("Direction");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut l.dir[0]).speed(0.02).prefix("x "));
                        ui.add(egui::DragValue::new(&mut l.dir[1]).speed(0.02).prefix("y "));
                        ui.add(egui::DragValue::new(&mut l.dir[2]).speed(0.02).prefix("z "));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Couleur");
                        ui.color_edit_button_rgb(&mut l.color);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Ambiante");
                        ui.add(egui::Slider::new(&mut l.ambient, 0.0..=1.0));
                    });
                });
                ui.collapsing("🌫 Ciel & brouillard", |ui| {
                    let sky = &mut scene.sky;
                    ui.horizontal(|ui| {
                        ui.label("Ciel — horizon");
                        ui.color_edit_button_rgb(&mut sky.horizon_color);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Ciel — zénith");
                        ui.color_edit_button_rgb(&mut sky.zenith_color);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Brouillard");
                        ui.color_edit_button_rgb(&mut sky.fog_color);
                    });
                    ui.add(
                        egui::Slider::new(&mut sky.fog_density, 0.0..=1.0)
                            .text("densité du brouillard"),
                    );
                    ui.add(
                        egui::Slider::new(&mut sky.bloom_intensity, 0.0..=3.0).text("bloom"),
                    );
                    ui.add(
                        egui::Slider::new(&mut sky.sun_glow, 0.0..=3.0).text("halo du soleil"),
                    );
                    ui.add(
                        egui::Slider::new(&mut sky.fog_height_falloff, 0.0..=1.0)
                            .text("brouillard : décroissance en altitude"),
                    )
                    .on_hover_text(
                        "0 = brouillard uniforme. Au-dessus, la brume stagne sous \
                         l'altitude de base et s'éclaircit en montant (vallée embrumée).",
                    );
                    ui.add(
                        egui::Slider::new(&mut sky.fog_height_base, -50.0..=50.0)
                            .text("brouillard : altitude de base"),
                    );
                    ui.weak(
                        "Halo autour des zones dont la radiance dépasse 1.0 (émissifs, \
                         spéculaire fort) ; coupé automatiquement en qualité Basse.",
                    );
                });
                if let Some(pl) = scene.platformer.as_mut() {
                    ui.collapsing("🕹 Plateformer 2D", |ui| {
                        ui.checkbox(&mut pl.lock_z, "Déplacement sur X seulement (verrou Z)");
                        ui.add(
                            egui::DragValue::new(&mut pl.plane_z)
                                .speed(0.1)
                                .prefix("plan de jeu z = "),
                        );
                        ui.checkbox(
                            &mut pl.instant_respawn,
                            "Mort instantanée + réapparition au point de contrôle",
                        );
                        ui.add(
                            egui::DragValue::new(&mut pl.kill_y)
                                .speed(0.1)
                                .prefix("mort sous y = "),
                        );
                        ui.add(
                            egui::Slider::new(&mut pl.pixel_scale, 1..=8)
                                .text("pixelisation (Play)"),
                        );
                        ui.checkbox(&mut pl.tombstones, "Tombe à chaque mort");
                        if let Some(gc) = scene.game_camera.as_mut() {
                            ui.add(
                                egui::Slider::new(&mut gc.ortho_height, 0.0..=40.0)
                                    .text("hauteur orthographique (0 = perspective)"),
                            );
                        } else {
                            ui.weak(
                                "Définir une caméra de jeu (📷) pour régler la vue \
                                 orthographique de côté.",
                            );
                        }
                        ui.weak(
                            "Scripts : obj.visible (lecture/écriture), deaths, \
                             checkpoint(x,y,z), teleport(x,y,z) — cf. docs/LUA_API.md.",
                        );
                    });
                }
                if !scene.point_lights.is_empty() {
                    ui.collapsing(
                        format!("💡 Lumières ponctuelles ({})", scene.point_lights.len()),
                        |ui| {
                            let mut remove = None;
                            for (idx, pl) in scene.point_lights.iter_mut().enumerate() {
                                ui.horizontal(|ui| {
                                    ui.label(format!("#{idx}"));
                                    ui.color_edit_button_rgb(&mut pl.color);
                                    if ui.small_button("🗑").clicked() {
                                        remove = Some(idx);
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut pl.position[0])
                                            .speed(0.05)
                                            .prefix("x "),
                                    );
                                    ui.add(
                                        egui::DragValue::new(&mut pl.position[1])
                                            .speed(0.05)
                                            .prefix("y "),
                                    );
                                    ui.add(
                                        egui::DragValue::new(&mut pl.position[2])
                                            .speed(0.05)
                                            .prefix("z "),
                                    );
                                });
                                ui.add(
                                    egui::Slider::new(&mut pl.intensity, 0.0..=5.0)
                                        .text("intensité"),
                                );
                                ui.add(egui::Slider::new(&mut pl.range, 0.5..=30.0).text("portée"));
                                ui.add(
                                    egui::Slider::new(&mut pl.spot_angle, 0.0..=89.0)
                                        .text("cône (0 = point)"),
                                );
                                if pl.spot_angle > 0.0 {
                                    ui.horizontal(|ui| {
                                        ui.label("dir");
                                        ui.add(
                                            egui::DragValue::new(&mut pl.spot_dir[0])
                                                .speed(0.02)
                                                .prefix("x "),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut pl.spot_dir[1])
                                                .speed(0.02)
                                                .prefix("y "),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut pl.spot_dir[2])
                                                .speed(0.02)
                                                .prefix("z "),
                                        );
                                    });
                                }
                                ui.separator();
                            }
                            if let Some(i) = remove {
                                scene.point_lights.remove(i);
                            }
                        },
                    );
                }
                ui.horizontal(|ui| {
                    if scene.game_camera.is_some() {
                        ui.label("🎥 Caméra de jeu définie");
                        if ui.small_button("✕").on_hover_text("Retirer").clicked() {
                            actions.clear_game_camera = true;
                        }
                        if ui
                            .small_button("⟳")
                            .on_hover_text("Recadrer sur la vue")
                            .clicked()
                        {
                            actions.set_game_camera = true;
                        }
                    } else if ui
                        .button("🎥 Définir la caméra de jeu")
                        .on_hover_text("Fige la vue actuelle comme point de vue de Play")
                        .clicked()
                    {
                        actions.set_game_camera = true;
                    }
                });
                ui.separator();
                match *selection {
                    Some(i) if i < scene.objects.len() => {
                        // Boutons tactiles définis (pour mapper le saut), copiés avant l'emprunt mut.
                        let mobile_buttons = scene.mobile.buttons.clone();
                        // Clips d'animation du glTF de cet objet (roadmap post-audit UX
                        // 2026-09-04, 5.2) — avant, seul `obj.anim = "…"` en Lua les
                        // pilotait, aucune liste dans l'éditeur.
                        let clip_names: Vec<String> = match scene.objects[i].mesh {
                            crate::scene::MeshKind::Imported(m) => scene
                                .imported
                                .get(m as usize)
                                .map(|im| im.clips.iter().map(|c| c.name.clone()).collect())
                                .unwrap_or_default(),
                            _ => Vec::new(),
                        };
                        // Noms des autres objets, pour la cible d'une articulation
                        // (`SceneObject::joint`) — copiés avant l'emprunt mut de l'objet.
                        let other_names: Vec<String> = scene
                            .objects
                            .iter()
                            .enumerate()
                            .filter(|(k, _)| *k != i)
                            .map(|(_, o)| o.name.clone())
                            .collect();
                        // Activer le joystick après l'emprunt mut de l'objet (cf. plus bas).
                        let mut need_joystick = false;
                        let obj = &mut scene.objects[i];
                        ui.horizontal(|ui| {
                            ui.label("Nom");
                            ui.text_edit_singleline(&mut obj.name);
                            if ui.small_button("▲").on_hover_text("Monter").clicked() {
                                actions.move_in_list = Some(false);
                            }
                            if ui.small_button("▼").on_hover_text("Descendre").clicked() {
                                actions.move_in_list = Some(true);
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Couleur (teinte)");
                            ui.color_edit_button_rgb(&mut obj.color);
                        });
                        ui.horizontal(|ui| {
                            ui.label("Texture");
                            if ui.button("Choisir…").clicked() {
                                dialogs.open(
                                    file_dialogs::DialogRequest::PickFile {
                                        filter: "Image",
                                        extensions: &["png", "jpg", "jpeg"],
                                    },
                                    DialogTarget::ObjectTexture { index: i },
                                );
                            }
                            if !obj.texture.is_empty() && ui.button("✕").clicked() {
                                obj.texture.clear();
                            }
                            let t = if obj.texture.is_empty() {
                                "(aucune)".to_string()
                            } else {
                                std::path::Path::new(&obj.texture)
                                    .file_name()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            };
                            ui.label(t);
                        });
                        ui.horizontal(|ui| {
                            ui.label("Portée du prefab");
                            ui.add(
                                egui::TextEdit::singleline(&mut panels.prefab_scope_name)
                                    .hint_text("Général (vide) ou nom de scène/projet")
                                    .desired_width(160.0),
                            )
                            .on_hover_text(
                                "Vide = prefab général, visible depuis toute scène. Un nom \
                                 (ex. « Mmorpg ») range le prefab à part, propre à cette \
                                 scène/ce projet — même champ que la section « Prefabs de \
                                 cette scène » du navigateur d'assets.",
                            );
                        });
                        ui.horizontal(|ui| {
                            if ui
                                .button("🧊 Créer un prefab depuis la sélection")
                                .on_hover_text(
                                    "Enregistre cet objet comme prefab réutilisable, dans la \
                                     portée ci-dessus — cf. navigateur d'assets.",
                                )
                                .clicked()
                            {
                                let scope = if panels.prefab_scope_name.trim().is_empty() {
                                    crate::assets::PrefabScope::General
                                } else {
                                    crate::assets::PrefabScope::Scene(
                                        panels.prefab_scope_name.trim().to_string(),
                                    )
                                };
                                actions.save_as_prefab = Some(scope);
                            }
                            if obj.prefab.is_some()
                                && ui
                                    .button("🔄 Resynchroniser les instances")
                                    .on_hover_text(
                                        "Réapplique le prefab source à toutes ses \
                                         instances de la scène (sauf leurs surcharges).",
                                    )
                                    .clicked()
                            {
                                actions.sync_prefab_instances = true;
                            }
                        });
                        ui.separator();
                        transform_editor(ui, &mut obj.transform);
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label("Physique");
                            ui.selectable_value(&mut obj.physics, PhysicsKind::None, "Aucune");
                            ui.selectable_value(&mut obj.physics, PhysicsKind::Static, "Statique");
                            ui.selectable_value(
                                &mut obj.physics,
                                PhysicsKind::Dynamic,
                                "Dynamique",
                            );
                            ui.selectable_value(
                                &mut obj.physics,
                                PhysicsKind::Kinematic,
                                "Cinématique",
                            )
                            .on_hover_text(
                                "Objet déplacé par script qui collisionne avec le monde : \
                                 il glisse contre les murs, objets fixes et joueurs au \
                                 lieu de les traverser.",
                            );
                        });
                        if obj.physics != PhysicsKind::None {
                            ui.horizontal(|ui| {
                                use crate::runtime::physics::ColliderShape as Cs;
                                // Vocabulaire français (roadmap post-audit UX v2
                                // 2026-09-04, 4.2) : « Collider »/« Box » → volume de
                                // collision / boîte.
                                ui.label("Volume de collision").on_hover_text(
                                    "Forme invisible utilisée pour les collisions physiques \
                                     (rebonds, blocages) — indépendante du mesh visible affiché.",
                                );
                                ui.selectable_value(&mut obj.collider_shape, Cs::Auto, "Auto")
                                    .on_hover_text(
                                        "Devine la forme la plus proche du mesh (Box pour un \
                                         cube, Sphère pour... une sphère, etc.) — le bon choix \
                                         par défaut, à ne changer qu'en cas de comportement \
                                         physique inattendu.",
                                    );
                                ui.selectable_value(&mut obj.collider_shape, Cs::Box, "Boîte");
                                ui.selectable_value(&mut obj.collider_shape, Cs::Sphere, "Sphère");
                                ui.selectable_value(&mut obj.collider_shape, Cs::Capsule, "Capsule");
                                // TriMesh/ConvexHull : n'ont de sens que pour un modèle importé
                                // — leur géométrie vient des vertices du glTF, rien de tel
                                // n'existe pour une primitive (Cube/Sphère/...).
                                if matches!(obj.mesh, crate::scene::MeshKind::Imported(_)) {
                                    ui.selectable_value(
                                        &mut obj.collider_shape,
                                        Cs::ConvexHull,
                                        "Enveloppe convexe",
                                    )
                                    .on_hover_text(
                                        "Fidèle à la forme importée, utilisable en dynamique.",
                                    );
                                    ui.selectable_value(&mut obj.collider_shape, Cs::TriMesh, "Silhouette exacte")
                                        .on_hover_text(
                                            "Un triangle par triangle du mesh — décor statique \
                                             uniquement (repli automatique sur Enveloppe convexe \
                                             si l'objet est dynamique).",
                                        );
                                }
                            });
                            ui.checkbox(&mut obj.ccd, "Anti-traversée (CCD)").on_hover_text(
                                "Détection de collision continue — pour un objet rapide et \
                                 fin (missile) qui pourrait sinon traverser un mur mince sans \
                                 jamais entrer en collision. Coûteux : à réserver aux objets \
                                 qui en ont réellement besoin.",
                            );
                            ui.horizontal(|ui| {
                                ui.label("Couches (bits)");
                                ui.add(egui::DragValue::new(&mut obj.collision_layer).hexadecimal(
                                    8, false, true,
                                ))
                                .on_hover_text("Couche(s) que cet objet occupe.");
                                ui.label("Masque");
                                ui.add(egui::DragValue::new(&mut obj.collision_mask).hexadecimal(
                                    8, false, true,
                                ))
                                .on_hover_text(
                                    "Couches avec lesquelles cet objet entre en collision \
                                     (toutes par défaut — 0xFFFFFFFF).",
                                );
                            });
                            joint_editor(ui, obj, &other_names);
                        }
                        // `tap_action`/`TapAction` (actions intégrées sans script — Hide,
                        // ChangeColor…) et les indicateurs live du toucher ont été retirés de
                        // l'Inspecteur à la demande de l'utilisateur (19 juillet 2026) : tout
                        // se code en Lua désormais, plus de ComboBox ici. Le champ `tap_action`
                        // reste côté moteur pour les scènes déjà déployées qui l'utilisent (ex.
                        // `examples/first_game`, « Pièce 1/2/3 » en Hide) — juste plus éditable
                        // depuis ce panneau.
                        ui.checkbox(&mut obj.tappable, "👆 Tactile (cliquable)")
                            .on_hover_text(
                                "En Play, un tap dessus expose obj.tapped/obj.touch_started/ \
                                 obj.touching/obj.touch_ended au script (panneau Script ci-dessous)",
                            );
                        // `obj.item_pickup` (case « Objet à ramasser ») retiré de l'Inspecteur
                        // (19 juillet 2026, demande utilisateur) : `add_item(kind, n)` en script
                        // sur `obj.triggered` couvre le même besoin (ajoute au sac du joueur,
                        // cf. `AppState::add_item`). Le champ reste au moteur pour les scènes
                        // qui l'utiliseraient déjà en JSON.
                        // `obj.deadly` (case « Zone mortelle ») retiré de l'Inspecteur (19 juillet
                        // 2026, demande utilisateur) : `damage(999)` en script sur
                        // `obj.triggered` reproduit exactement le même résultat visible en solo
                        // (même flag `self.lost`, même son, même bannière — cf.
                        // `AppState::sim_step`) sans case dédiée. Le champ reste au moteur pour
                        // les scènes qui l'utiliseraient déjà en JSON.
                        ui.checkbox(&mut obj.trigger, "🎯 Zone de déclenchement")
                            .on_hover_text(
                                "En Play, expose obj.triggered au script quand le joueur entre \
                                 dans sa zone, et obj.overlapped / obj.overlap_count / \
                                 obj.overlap_names pour tout corps physique qui la traverse \
                                 (caisse, créature…) — plaque de pression, piège, zone de dépôt. \
                                 La zone reste immatérielle : elle ne bloque rien.",
                            );
                        ui.separator();
                        ui.collapsing("Matériau", |ui| {
                            ui.horizontal(|ui| {
                                ui.label("Métallique");
                                ui.add(egui::Slider::new(&mut obj.metallic, 0.0..=1.0))
                                    .on_hover_text(
                                        "0 = plastique/bois (reflets diffus), 1 = métal pur \
                                         (reflets nets, pas de couleur diffuse). La plupart des \
                                         objets du quotidien sont proches de 0.",
                                    );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Rugosité");
                                ui.add(egui::Slider::new(&mut obj.roughness, 0.04..=1.0))
                                    .on_hover_text(
                                        "Bas = surface lisse et brillante (reflet net, comme du \
                                         verre poli), haut = surface mate mais diffuse la lumière \
                                         (reflet étalé, comme du plâtre).",
                                    );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Émission");
                                ui.add(egui::Slider::new(&mut obj.emissive, 0.0..=3.0))
                                    .on_hover_text(
                                        "0 = l'objet ne brille pas par lui-même (couleur normale, \
                                         éclairée par les lumières de la scène). Au-dessus de 0, \
                                         l'objet émet sa propre lumière (néon, écran, lave).",
                                    );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Opacité");
                                ui.add(egui::Slider::new(&mut obj.opacity, 0.0..=1.0))
                                    .on_hover_text(
                                        "1 = opaque. En dessous, l'objet devient translucide \
                                         (eau, verre, fantôme) : dessiné après le décor, du plus \
                                         loin au plus près, sans projeter d'ombre.",
                                    );
                            });
                            ui.horizontal(|ui| {
                                let mut water_on = obj.water.is_some();
                                if ui
                                    .checkbox(&mut water_on, "Surface d'eau")
                                    .on_hover_text(
                                        "Rend l'objet comme de l'eau : vaguelettes animées, reflet \
                                         du ciel et du soleil, écume. Fonctionne sur un plan ou un \
                                         maillage importé ; combiner avec une opacité < 1 pour \
                                         laisser voir le fond.",
                                    )
                                    .changed()
                                {
                                    obj.water = water_on.then(WaterSurface::default);
                                }
                            });
                            if let Some(w) = obj.water.as_mut() {
                                ui.horizontal(|ui| {
                                    ui.label("Genre d'eau");
                                    egui::ComboBox::from_id_salt(("water_kind", i))
                                        .selected_text(w.kind.label())
                                        .show_ui(ui, |ui| {
                                            for k in WaterKind::ALL {
                                                ui.selectable_value(&mut w.kind, k, k.label());
                                            }
                                        });
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Courant");
                                    ui.add(egui::Slider::new(&mut w.flow_speed, 0.0..=10.0))
                                        .on_hover_text("Vitesse de défilement du motif (m/s).");
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Échelle");
                                    ui.add(egui::Slider::new(&mut w.scale, 0.05..=4.0))
                                        .on_hover_text("Finesse des vaguelettes (plus grand = plus serrées).");
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Écume");
                                    ui.add(egui::Slider::new(&mut w.foam, 0.0..=1.0))
                                        .on_hover_text("Quantité d'écume là où le maillage l'autorise.");
                                });
                            }
                        });
                        ui.separator();
                        ui.collapsing("Audio", |ui| {
                            let clip = obj
                                .audio
                                .as_ref()
                                .map(|a| a.clip.clone())
                                .unwrap_or_default();
                            ui.horizontal(|ui| {
                                if ui.button("Choisir un son…").clicked() {
                                    dialogs.open(
                                        file_dialogs::DialogRequest::PickFile {
                                            filter: "Audio",
                                            extensions: &["wav", "ogg", "flac", "mp3"],
                                        },
                                        DialogTarget::ObjectAudio {
                                            index: i,
                                            normalize: false,
                                        },
                                    );
                                }
                                if !clip.is_empty() && ui.button("▶ Tester").clicked() {
                                    actions.play_audio = Some(clip.to_string());
                                }
                            });
                            let label = if clip.is_empty() {
                                "(aucun)".to_string()
                            } else {
                                std::path::Path::new(&clip)
                                    .file_name()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            };
                            ui.label(label);
                            // Autoplay/spatialisation n'ont de sens que si un clip est choisi :
                            // évite de créer un `AudioSource` (donc un badge 🔊) juste en les cochant.
                            if let Some(a) = &mut obj.audio
                                && !a.clip.is_empty()
                            {
                                ui.checkbox(&mut a.autoplay, "Jouer au lancement (Play)");
                                ui.checkbox(&mut a.spatial, "🔊 Spatialisé (volume selon distance)")
                                    .on_hover_text(
                                        "Le volume au lancement décroît avec la distance à la caméra",
                                    );
                            }
                        });
                        ui.separator();
                        ui.collapsing("✨ Particules", |ui| {
                            use crate::runtime::particles::ParticleEmitter;
                            let mut particles_on = obj.particle_emitter.is_some();
                            if ui
                                .checkbox(&mut particles_on, "Émetteur de particules")
                                .on_hover_text(
                                    "Quads billboardés (toujours face caméra), alpha-blend, \
                                     triés par distance — fumée, étincelles, poussière, traînées \
                                     de vent. Scriptable via `particles(...)` (cf. LUA_API.md), qui \
                                     prend le dessus tant qu'il est rappelé.",
                                )
                                .changed()
                            {
                                obj.particle_emitter =
                                    particles_on.then(ParticleEmitter::default);
                            }
                            if let Some(em) = obj.particle_emitter.as_mut() {
                                ui.checkbox(&mut em.enabled, "Actif")
                                    .on_hover_text(
                                        "Décoché : garde les réglages mais n'émet rien (comme une \
                                         zone de vent sans `trigger`).",
                                    );
                                ui.horizontal(|ui| {
                                    ui.label("Taux");
                                    ui.add(egui::Slider::new(&mut em.rate, 0.0..=200.0))
                                        .on_hover_text("Particules émises par seconde.");
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Durée de vie");
                                    ui.add(
                                        egui::Slider::new(&mut em.lifetime_min, 0.05..=10.0)
                                            .text("min"),
                                    );
                                    ui.add(
                                        egui::Slider::new(&mut em.lifetime_max, 0.05..=10.0)
                                            .text("max"),
                                    );
                                });
                                if em.lifetime_max < em.lifetime_min {
                                    em.lifetime_max = em.lifetime_min;
                                }
                                ui.horizontal(|ui| {
                                    ui.label("Vitesse");
                                    ui.add(
                                        egui::Slider::new(&mut em.speed_min, 0.0..=20.0)
                                            .text("min"),
                                    );
                                    ui.add(
                                        egui::Slider::new(&mut em.speed_max, 0.0..=20.0)
                                            .text("max"),
                                    );
                                });
                                if em.speed_max < em.speed_min {
                                    em.speed_max = em.speed_min;
                                }
                                ui.horizontal(|ui| {
                                    ui.label("Direction");
                                    ui.add(egui::DragValue::new(&mut em.direction[0]).speed(0.02));
                                    ui.add(egui::DragValue::new(&mut em.direction[1]).speed(0.02));
                                    ui.add(egui::DragValue::new(&mut em.direction[2]).speed(0.02));
                                })
                                .response
                                .on_hover_text("Direction de base (monde), pas besoin d'être normalisée.");
                                ui.horizontal(|ui| {
                                    ui.label("Étalement");
                                    ui.add(egui::Slider::new(
                                        &mut em.spread,
                                        0.0..=std::f32::consts::PI,
                                    ))
                                    .on_hover_text(
                                        "Demi-angle du cône d'émission autour de la direction (0 = \
                                         toutes les particules partent exactement dans la direction).",
                                    );
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Taille");
                                    ui.add(
                                        egui::Slider::new(&mut em.size_min, 0.01..=2.0).text("min"),
                                    );
                                    ui.add(
                                        egui::Slider::new(&mut em.size_max, 0.01..=2.0).text("max"),
                                    );
                                });
                                if em.size_max < em.size_min {
                                    em.size_max = em.size_min;
                                }
                                ui.horizontal(|ui| {
                                    ui.label("Couleur");
                                    ui.color_edit_button_rgb(&mut em.color);
                                    ui.label("Opacité de départ");
                                    ui.add(egui::Slider::new(&mut em.start_alpha, 0.0..=1.0));
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Gravité");
                                    ui.add(egui::Slider::new(&mut em.gravity, -10.0..=10.0))
                                        .on_hover_text(
                                            "Accélération le long de -Y : positif = tombe \
                                             (étincelles), négatif = monte (fumée).",
                                        );
                                    ui.label("Freinage");
                                    ui.add(egui::Slider::new(&mut em.drag, 0.0..=5.0));
                                });
                            }
                        });
                        ui.separator();
                        ui.collapsing("🧩 Composants mobiles (Android)", |ui| {
                            use crate::scene::Controller;
                            ui.weak("Touch Area : voir « Tactile » ci-dessus.");
                            // `controller` est optionnel (composant) : les checkboxes le créent
                            // à la volée au premier cochage, et le suppriment si plus rien n'y
                            // reste actif (la grande majorité des objets n'en ont pas besoin).
                            let mut has_input =
                                obj.controller.as_ref().is_some_and(|c| c.input);
                            let mut has_gyro = obj.controller.as_ref().is_some_and(|c| c.gyro);
                            if ui
                                .checkbox(&mut has_input, "🕹 Récepteur de joystick")
                                .on_hover_text(
                                    "L'objet se déplace avec le joystick en Play (plan X/Z)",
                                )
                                .changed()
                            {
                                obj.controller.get_or_insert_with(Controller::default).input =
                                    has_input;
                                if has_input {
                                    // Active le joystick d'office : sans lui, rien à piloter en jeu.
                                    need_joystick = true;
                                }
                            }
                            if ui
                                .checkbox(&mut has_gyro, "📐 Gyroscope Controller (tilt)")
                                .on_hover_text("L'objet se déplace selon l'inclinaison de l'appareil")
                                .changed()
                            {
                                obj.controller.get_or_insert_with(Controller::default).gyro =
                                    has_gyro;
                            }
                            if !has_input && !has_gyro {
                                obj.controller = None;
                            }
                            if let Some(ctrl) = &mut obj.controller {
                                ui.horizontal(|ui| {
                                    ui.label("Vitesse");
                                    ui.add(egui::Slider::new(&mut ctrl.move_speed, 0.5..=10.0));
                                });
                                ui.weak("Pilotable : devient un corps dynamique (collisions + gravité).");
                                // Saut : choix du bouton tactile déclencheur.
                                ui.horizontal(|ui| {
                                    ui.label("🦘 Saut ← bouton");
                                    let sel = if ctrl.jump_button.is_empty() {
                                        "(aucun)".to_string()
                                    } else {
                                        ctrl.jump_button.clone()
                                    };
                                    egui::ComboBox::from_id_salt(("jump_btn", i))
                                        .selected_text(sel)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut ctrl.jump_button,
                                                String::new(),
                                                "(aucun)",
                                            );
                                            for b in &mobile_buttons {
                                                ui.selectable_value(
                                                    &mut ctrl.jump_button,
                                                    b.clone(),
                                                    b,
                                                );
                                            }
                                        });
                                });
                                if mobile_buttons.is_empty() {
                                    ui.weak("Ajoute un bouton via Ajouter › UI mobile pour le saut.");
                                }
                                if !ctrl.jump_button.is_empty() {
                                    ui.horizontal(|ui| {
                                        ui.label("Hauteur");
                                        ui.add(
                                            egui::Slider::new(&mut ctrl.jump_height, 0.3..=5.0)
                                                .suffix(" m"),
                                        );
                                    });
                                }
                                // Feu/Arme/Soin (fireball.rs) : mêmes combos bouton tactile que Saut.
                                let button_combo =
                                    |ui: &mut egui::Ui, label: &str, salt: &str, field: &mut String| {
                                        ui.horizontal(|ui| {
                                            ui.label(label);
                                            let sel = if field.is_empty() {
                                                "(aucun)".to_string()
                                            } else {
                                                field.clone()
                                            };
                                            egui::ComboBox::from_id_salt((salt, i))
                                                .selected_text(sel)
                                                .show_ui(ui, |ui| {
                                                    ui.selectable_value(
                                                        field,
                                                        String::new(),
                                                        "(aucun)",
                                                    );
                                                    for b in &mobile_buttons {
                                                        ui.selectable_value(field, b.clone(), b);
                                                    }
                                                });
                                        });
                                    };
                                button_combo(ui, "🔥 Feu ← bouton", "fire_btn", &mut ctrl.fire_button);
                                button_combo(
                                    ui,
                                    "🎒 Arme (cycle) ← bouton",
                                    "weapon_btn",
                                    &mut ctrl.weapon_button,
                                );
                                button_combo(ui, "❤ Soin ← bouton", "heal_btn", &mut ctrl.heal_button);
                            }
                            ui.horizontal(|ui| {
                                ui.label("📳 Vibration au tap");
                                let mut on = obj.vibrate_on_tap > 0;
                                if ui.checkbox(&mut on, "").changed() {
                                    obj.vibrate_on_tap = if on { 80 } else { 0 };
                                }
                                if obj.vibrate_on_tap > 0 {
                                    ui.add(
                                        egui::Slider::new(&mut obj.vibrate_on_tap, 20..=400)
                                            .suffix(" ms"),
                                    );
                                }
                            });
                        });
                        ui.separator();
                        if !clip_names.is_empty() {
                            ui.horizontal(|ui| {
                                ui.label("Animation");
                                let current = obj
                                    .animation
                                    .as_ref()
                                    .map(|a| a.clip.clone())
                                    .filter(|c| !c.is_empty())
                                    .unwrap_or_else(|| "(pose de liaison)".to_string());
                                egui::ComboBox::from_id_salt("inspector_anim_clip")
                                    .selected_text(&current)
                                    .show_ui(ui, |ui| {
                                        if ui.selectable_label(obj.animation.is_none(), "(pose de liaison)").clicked() {
                                            obj.animation = None;
                                        }
                                        for name in &clip_names {
                                            let selected = obj.animation.as_ref().is_some_and(|a| &a.clip == name);
                                            if ui.selectable_label(selected, name).clicked() {
                                                match &mut obj.animation {
                                                    Some(a) => a.set_clip(name.clone()),
                                                    None => {
                                                        obj.animation = Some(crate::scene::AnimationState {
                                                            clip: name.clone(),
                                                            ..Default::default()
                                                        })
                                                    }
                                                }
                                            }
                                        }
                                    });
                            })
                            .response
                            .on_hover_text("Clip joué en Play (aussi pilotable en Lua : obj.anim = \"nom\")");
                            locomotion_editor(ui, obj, &clip_names);
                        }
                        ui.collapsing("Script (Lua)", |ui| {
                            if ui
                                .button("📝  Ouvrir dans l'éditeur de script")
                                .on_hover_text("Fenêtre dédiée, redimensionnable, avec l'erreur en ligne")
                                .clicked()
                            {
                                panels.script_editor = true;
                            }
                            ui.label(
                                "Variables : obj.x/y/z, obj.rx/ry/rz (°), obj.sx/sy/sz, \
                                 obj.r/g/b, obj.tapped, obj.touch_started, obj.touching, \
                                 obj.touch_ended, obj.triggered, obj.overlapped, \
                                 obj.overlap_names, obj.hit, obj.hit_speed, \
                                 obj.hit_names, dt, time, input.jx/jy, \
                                 input.btn.<nom>, tilt.x/y, vibrate(ms), set_health(0..1), \
                                 add_item(kind, n), tube(note, force)",
                            );
                            ui.add(
                                egui::TextEdit::multiline(&mut obj.script)
                                    .code_editor()
                                    .desired_rows(4)
                                    .hint_text("ex : obj.ry = obj.ry + dt * 90"),
                            );
                            // Dernière erreur Lua de cet objet (roadmap post-audit
                            // UX 2026-09-04, 1.3) — avant, seule la Console la
                            // montrait, une ligne par frame.
                            if let Some(err) = status.script_errors.get(&i) {
                                ui.colored_label(
                                    egui::Color32::from_rgb(240, 115, 106),
                                    format!("⛔ {err}"),
                                );
                            }
                            // --- Génération par IA (DeepSeek) ---
                            ui.separator();
                            ui.label("✨ Générer par IA");
                            ui.add(
                                egui::TextEdit::multiline(ai_prompt)
                                    .desired_rows(2)
                                    .hint_text(
                                        "Décris le comportement, ex : « tourne lentement et \
                                         grossit quand on le touche »",
                                    ),
                            );
                            let has_key = !settings.deepseek_api_key.trim().is_empty();
                            let can_gen =
                                has_key && !status.ai_busy && !ai_prompt.trim().is_empty();
                            let can_opt =
                                has_key && !status.ai_busy && !obj.script.trim().is_empty();
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(can_gen, egui::Button::new("✨ Générer"))
                                    .on_hover_text("Crée un script à partir de la consigne")
                                    .clicked()
                                {
                                    actions.ai_generate = Some((
                                        i,
                                        crate::app::ai::AiRequest {
                                            api_key: settings.deepseek_api_key.clone(),
                                            model: settings.deepseek_model.clone(),
                                            temperature: settings.deepseek_temperature,
                                            prompt: ai_prompt.clone(),
                                        },
                                    ));
                                }
                                if ui
                                    .add_enabled(can_opt, egui::Button::new("🔧 Optimiser"))
                                    .on_hover_text("Améliore/corrige le script actuel")
                                    .clicked()
                                {
                                    let extra = ai_prompt.trim();
                                    let consigne = if extra.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" Tiens compte de : {extra}.")
                                    };
                                    let prompt = format!(
                                        "Améliore et optimise ce script Lua (corrige les bugs, \
                                         simplifie, garde le même comportement).{consigne}\n\n\
                                         Script actuel :\n{}",
                                        obj.script
                                    );
                                    actions.ai_generate = Some((
                                        i,
                                        crate::app::ai::AiRequest {
                                            api_key: settings.deepseek_api_key.clone(),
                                            model: settings.deepseek_model.clone(),
                                            temperature: settings.deepseek_temperature,
                                            prompt,
                                        },
                                    ));
                                }
                                if status.ai_busy {
                                    ui.spinner();
                                    ui.label("IA…");
                                } else if !has_key {
                                    ui.label("clé API requise (⚙ Paramètres)");
                                }
                            });
                        });
                        ui.separator();
                        if ui.button("🗑 Supprimer").clicked() {
                            actions.delete = Some(i);
                        }
                        // L'emprunt mut de `obj` est terminé : on peut toucher scene.mobile.
                        if need_joystick {
                            scene.mobile.joystick = true;
                        }
                    }
                    _ => {
                        // État vide utile (roadmap post-audit UX v2 2026-09-04,
                        // 6.5) : dire quoi faire, et offrir le premier geste.
                        ui.label(
                            "Clique un objet dans la vue 3D ou la hiérarchie — ou ajoute-en un :",
                        );
                        if ui.button("➕ Cube").clicked() {
                            actions.add = Some(MeshKind::Cube);
                        }
                    }
                }
                    });
            });
}

/// Barre d'outils rapide (haut de l'éditeur : lecture/pause/stop, échelle de
/// temps, outils de gizmo, undo/redo, sauvegarde, dupliquer/supprimer,
/// aperçu mobile/HUD, vue de debug, Build APK/Run Device) — extraite de
/// `build_ui` (roadmap post-audit 2026-08-29, item 2.1, lot 4) : bloc
/// syntaxiquement autonome (un seul `egui::Panel::top("toolbar")`), déplacé
/// tel quel sans changer l'ordre ni la logique d'aucun bouton.
#[allow(clippy::too_many_arguments)] // même style que build_ui : un paramètre par donnée affichée
fn toolbar(
    root: &mut egui::Ui,
    playing: &mut bool,
    paused: &mut bool,
    time_scale: &mut f32,
    gizmo_mode: &mut GizmoMode,
    selection: &mut Option<usize>,
    selected: &mut Vec<usize>,
    device_preview: &mut bool,
    device_portrait: &mut bool,
    hud_preview: &mut HudPreview,
    panels: &mut Panels,
    scene: &mut Scene,
    status: &StatusInfo,
    export: &mut export::ExportPanel,
    actions: &mut UiActions,
) {
    egui::Panel::top("toolbar").show_inside(root, |ui| {
        ui.horizontal_wrapped(|ui| {
            // Play / Pause / Stop distincts (style lecteur).
            if !*playing {
                if ui
                    .button("▶ Play")
                    .on_hover_text(format!(
                        "Play / Stop ({})",
                        crate::app::shortcuts::menu_hint(crate::app::shortcuts::MenuItem::Play)
                    ))
                    .clicked()
                {
                    *playing = true;
                    *paused = false;
                }
            } else {
                let pause_label = if *paused {
                    "▶ Reprendre"
                } else {
                    "⏸ Pause"
                };
                if ui.button(pause_label).clicked() {
                    *paused = !*paused;
                }
                if ui.button("⏹ Stop").clicked() {
                    *playing = false;
                    *paused = false;
                }
                // Pas unique : n'a de sens qu'en pause.
                if ui
                    .add_enabled(*paused, egui::Button::new("⏭"))
                    .on_hover_text("Avancer d'un pas fixe")
                    .clicked()
                {
                    actions.step_frame = true;
                }
            }
            ui.separator();
            // Time scale : ralenti/accélère la simulation pour déboguer la
            // physique et le réseau. Préréglages + valeur affichée plutôt qu'un slider :
            // les valeurs qui comptent en pratique sont peu nombreuses (figé/ralenti/normal/rapide).
            ui.label("⏱");
            for (label, value) in [("¼×", 0.25), ("½×", 0.5), ("1×", 1.0), ("2×", 2.0)] {
                if ui.selectable_label(*time_scale == value, label).clicked() {
                    *time_scale = value;
                }
            }
            ui.separator();
            // Outils en icônes seules (les noms sont au survol et dans le menu
            // Outils), dans l'ordre des raccourcis Q W E R T Y. Icônes choisies
            // dans la couverture réelle des polices d'egui — 🖐 et ⤢ n'y sont
            // pas et rendaient des carrés (tofu).
            ui.selectable_value(gizmo_mode, GizmoMode::Pan, "✋")
                .on_hover_text(
                    "Main (Q) : glisser = déplacer la vue — aussi : clic milieu ou Maj+glisser",
                );
            ui.selectable_value(gizmo_mode, GizmoMode::Translate, "↔")
                .on_hover_text("Déplacer l'objet (W)");
            ui.selectable_value(gizmo_mode, GizmoMode::Rotate, "↻")
                .on_hover_text("Tourner l'objet (E)");
            ui.selectable_value(gizmo_mode, GizmoMode::Scale, "⛶")
                .on_hover_text("Redimensionner l'objet (R)");
            ui.selectable_value(gizmo_mode, GizmoMode::Orbit, "🔄")
                .on_hover_text(
                    "Orbite libre (T) : glisser = tourner la vue (horizontal et vertical)",
                );
            ui.selectable_value(gizmo_mode, GizmoMode::Zoom, "🔍")
                .on_hover_text("Loupe (Y) : glisser haut/bas = zoom avant/arrière");
            if ui
                .add_enabled(selection.is_some(), egui::Button::new("⌖"))
                .on_hover_text("Cadrer la sélection (F)")
                .clicked()
            {
                actions.focus_selection = true;
            }
            ui.separator();
            // Grisés quand il n'y a rien à annuler/rétablir (roadmap post-audit
            // UX v2 2026-09-04, 4.3).
            if ui
                .add_enabled(status.has_undo, egui::Button::new("↩"))
                .on_hover_text(format!(
                    "Annuler ({})",
                    crate::app::shortcuts::menu_hint(crate::app::shortcuts::MenuItem::Undo)
                ))
                .clicked()
            {
                actions.undo = true;
            }
            if ui
                .add_enabled(status.has_redo, egui::Button::new("↪"))
                .on_hover_text(format!(
                    "Rétablir ({})",
                    crate::app::shortcuts::menu_hint(crate::app::shortcuts::MenuItem::Redo)
                ))
                .clicked()
            {
                actions.redo = true;
            }
            ui.separator();
            // Inactif pendant Play (roadmap post-audit UX v2 2026-09-04, 1.8) :
            // enregistrer écrasait la scène du projet avec l'état simulé.
            if ui
                .add_enabled(!*playing, egui::Button::new("💾"))
                .on_hover_text("Enregistrer")
                .on_disabled_hover_text("Arrête la partie pour enregistrer")
                .clicked()
            {
                actions.save = true;
            }
            ui.separator();
            let has_sel = selection.is_some();
            if ui
                .add_enabled(has_sel, egui::Button::new("⧉"))
                .on_hover_text("Dupliquer (Cmd+D)")
                .clicked()
            {
                actions.duplicate = true;
            }
            if ui
                .add_enabled(has_sel, egui::Button::new("🗑"))
                .on_hover_text("Supprimer")
                .clicked()
            {
                actions.delete = *selection;
            }
            ui.separator();
            // Aperçu mobile : cadre téléphone + orientation.
            if ui
                .selectable_label(*device_preview, "📱 Aperçu mobile")
                .on_hover_text("Affiche la scène dans un écran de téléphone (mode jeu tactile)")
                .clicked()
            {
                *device_preview = !*device_preview;
                if *device_preview {
                    // On passe en « mode jeu » : pas d'objet sélectionné/gizmo.
                    *selection = None;
                    selected.clear();
                }
            }
            if *device_preview {
                let label = if *device_portrait {
                    "⟳ Portrait"
                } else {
                    "⟳ Paysage"
                };
                if ui
                    .button(label)
                    .on_hover_text("Basculer l'orientation")
                    .clicked()
                {
                    *device_portrait = !*device_portrait;
                }
            }
            // Aperçu HUD : voir réticule/inventaire/joueurs en Édition,
            // sans passer par Play (cf. `HudPreview`).
            if ui
                .selectable_label(hud_preview.open, "👁 Aperçu HUD")
                .on_hover_text(
                    "Prévisualise les overlays de jeu (réticule, inventaire, joueurs…) \
                     en Édition, sans lancer Play",
                )
                .clicked()
            {
                hud_preview.open = !hud_preview.open;
            }
            // Widgets HUD déclaratifs (`Scene::hud_widgets`) : texte/image/jauge/
            // bouton ancrés dans la scène — cf. Sprint 109.
            if ui
                .selectable_label(panels.hud_widgets_editor, "🧩 Widgets HUD")
                .on_hover_text(
                    "Ajouter/éditer des widgets HUD déclaratifs (texte, image, jauge, bouton)",
                )
                .clicked()
            {
                panels.hud_widgets_editor = !panels.hud_widgets_editor;
            }
            if ui
                .selectable_label(scene.camera_follow, "🎥 Suivi")
                .on_hover_text("En Play, la caméra suit le joueur (objet scripté)")
                .clicked()
            {
                scene.camera_follow = !scene.camera_follow;
            }
            if ui
                .selectable_label(scene.platformer.is_some(), "🕹 2D")
                .on_hover_text(
                    "Mode plateformer 2D : déplacement sur X + saut, mort instantanée \
                     et réapparition au point de contrôle, rendu pixelisé en Play. \
                     Réglages dans l'inspecteur de scène (section « Plateformer 2D »).",
                )
                .clicked()
            {
                scene.platformer = match scene.platformer {
                    Some(_) => None,
                    None => Some(crate::scene::Platformer2D::default()),
                };
            }
            if ui
                .selectable_label(status.grid, "▦ Grille")
                .on_hover_text("Grille de référence au sol (édition)")
                .clicked()
            {
                actions.toggle_grid = true;
            }
            if ui
                .selectable_label(status.snap, "🧲 Aimanter")
                .on_hover_text(
                    "Aimanter position (pas 0.5) et rotation (pas 15°) au gizmo — \
                     tenir Ctrl pendant un glissé inverse ponctuellement ce réglage",
                )
                .clicked()
            {
                actions.toggle_snap = true;
            }
            // Vue de debug : remplace l'éclairage par les normales ou la
            // profondeur, pour voir directement ce que le pipeline calcule.
            ui.separator();
            ui.label("👁");
            for view in crate::app::DebugView::ALL {
                if ui
                    .selectable_label(status.debug_view == view, view.label())
                    .clicked()
                {
                    actions.set_debug_view = Some(view);
                }
            }
            // Panneau d'export + lancement sur l'appareil : différenciateurs du
            // moteur (passent à la ligne si étroit). Un seul libellé pour l'export
            // partout — menus Fichier/Outils, ce bouton, titre du panneau (roadmap
            // post-audit UX v2 2026-09-04, 4.1) : le bouton ouvre tout le panneau
            // (.dmg / .apk / .ipa / web), pas seulement la compilation de l'APK.
            ui.separator();
            if ui
                .selectable_label(export.open, "📦 Compiler & exporter")
                .on_hover_text("Panneau Compiler & exporter (.dmg / .apk / .ipa / web)")
                .clicked()
            {
                export.open = !export.open;
            }
            if ui
                .button("📲 Lancer sur l'appareil")
                .on_hover_text(
                    "Compile l'APK, l'installe et le lance sur le téléphone branché (adb)",
                )
                .clicked()
            {
                actions.run_device = true;
            }
        });
    });
}

/// Overlays affichés uniquement en Play : mini-carte (coin ou plein écran
/// sur `M`), HUD des collectibles, bannières de fin de manche/défaite/vague —
/// extrait de `build_ui` (roadmap post-audit 2026-08-29, item 2.1, lot 3).
/// Toutes ces vues sont déjà des fonctions autonomes d'`editor/windows.rs`/
/// `editor/hud.rs` ; ce bloc ne fait que les enchaîner dans le même ordre
/// qu'avant l'extraction, sans changer de logique. Appelé seulement quand
/// `playing` est vrai (vérifié par l'appelant), donc pas de paramètre
/// `playing` ici — sa négation garderait tout le corps mort, comme les `if
/// *playing && …` individuels qu'il remplace.
#[allow(clippy::too_many_arguments)] // même style que build_ui : un paramètre par donnée affichée
fn play_overlays(
    root: &mut egui::Ui,
    scene: &Scene,
    panels: &mut Panels,
    play_rect: egui::Rect,
    minimap: &crate::app::MinimapData,
    locale: crate::app::locale::Locale,
    hud_scale: f32,
    game_time: Option<f32>,
    score: u32,
    round_summary: Option<&[crate::net::protocol::RoundPlayerSummary]>,
    round_summary_won: bool,
    round_contract_label: Option<&str>,
    lost: bool,
    defeated: bool,
    death_cause: Option<crate::net::protocol::DeathCause>,
    wave_banner_flash: f32,
    wave_banner_wave: u32,
    spectating: Option<&str>,
    // Touche de saut réelle pour le texte spectateur (roadmap v2 1.9).
    switch_key: &str,
) {
    // Carte (mini-carte permanente + plein écran sur `M`) : les deux vues
    // vivent dans `editor/windows.rs` et n'étaient jusqu'ici câblées que dans
    // `run_player_overlay` (build joueur/mobile réel) — absentes du Play
    // testé depuis l'éditeur (bouton ▶ Play, ce `build_ui`), qui passe par un
    // chemin de rendu séparé. Même état partagé (`Panels::map_open`/
    // `map_zoom`/`map_pan`), donc la touche `M` (cf. `Renderer::toggle_player_map`,
    // maintenant armée aussi hors mode `--player`) les bascule ici aussi.
    if panels.map_open {
        if player_map_overlay(
            root.ctx(),
            play_rect,
            minimap,
            locale,
            false,
            &mut panels.map_zoom,
            &mut panels.map_pan,
        ) {
            panels.map_open = false;
        }
    } else {
        player_corner_minimap(root.ctx(), play_rect, minimap, hud_scale);
    }
    if let Some((c, t)) = scene.collectibles() {
        collectibles_hud(
            root.ctx(),
            play_rect,
            c,
            t,
            game_time,
            score,
            locale,
            hud_scale,
        );
    }
    if let Some(summary) = round_summary {
        round_summary_banner(
            root.ctx(),
            play_rect,
            round_summary_won,
            summary,
            round_contract_label,
            locale,
            hud_scale,
        );
    } else if lost {
        lose_banner(root.ctx(), play_rect, locale, hud_scale);
    } else if defeated {
        defeated_banner(
            root.ctx(),
            play_rect,
            death_cause,
            locale,
            hud_scale,
            spectating,
            switch_key,
        );
    }
    if wave_banner_flash > 0.0 {
        wave_start_banner(
            root.ctx(),
            play_rect,
            wave_banner_wave,
            wave_banner_flash,
            locale,
            hud_scale,
        );
    }
}

/// Fin de manche (bouton « Rejouer », `restart_button`), overlay tactile
/// mobile (`mobile_overlay`) et widgets HUD déclaratifs de la scène
/// (`hud_widgets`) — extrait de `build_ui` (roadmap post-audit 2026-08-29,
/// item 2.1, lot 2) : bloc contigu, dépend uniquement de `play_rect`/
/// `hud_scale` déjà calculés par l'appelant (aperçu mobile), sans lecture ni
/// écriture d'un autre état de `build_ui`.
#[allow(clippy::too_many_arguments)] // même style que build_ui : un paramètre par donnée affichée
fn end_of_round_and_hud_widgets(
    root: &mut egui::Ui,
    scene: &mut Scene,
    playing: &mut bool,
    input_state: &mut crate::app::PlayerInput,
    won: bool,
    lost: bool,
    round_summary: Option<&[crate::net::protocol::RoundPlayerSummary]>,
    round_summary_won: bool,
    play_rect: egui::Rect,
    locale: crate::app::locale::Locale,
    hud_scale: f32,
    hud_preview: &mut HudPreview,
    hud_health: Option<f32>,
    score: u32,
    kills: u32,
    wave: u32,
    deaths: u32,
    run_time: f32,
    hud_texts: &std::collections::HashMap<String, String>,
    hud_image_cache: &mut HudImageCache,
    actions: &mut UiActions,
    // Sensibilité souris des Paramètres (roadmap post-audit UX v2 2026-09-04,
    // 5.6) : l'orbite au pointeur de l'aperçu mobile la suit comme la caméra
    // de `picking`.
    mouse_sensitivity: f32,
) {
    // Fin de partie : bouton « Rejouer » (preview éditeur, comme sur APK).
    // `round_summary_won` prime sur `won` (local, pensé pour un joueur solo)
    // dès qu'un résumé de salon réseau est présent.
    let round_over = won || lost || round_summary.is_some();
    let round_display_won = round_summary.map_or(won, |_| round_summary_won);
    if *playing
        && round_over
        && restart_button(root.ctx(), play_rect, round_display_won, locale, hud_scale)
    {
        actions.restart = true;
    }
    if *playing && scene.mobile.any() {
        // Aperçu éditeur : la souris simule un doigt via egui (`tracked =
        // false`), marge de repli si la scène la demande (roadmap v2 5.4).
        let insets = crate::app::touch::safe_insets(play_rect, None, scene.mobile.safe_area);
        let rect = crate::app::touch::inset_rect(play_rect, insets);
        mobile_overlay(
            root.ctx(),
            rect,
            &scene.mobile,
            input_state,
            hud_scale,
            false,
            mouse_sensitivity,
        );
    } else {
        input_state.joy = (0.0, 0.0);
        input_state.buttons.clear();
        input_state.touch_stick = None;
        input_state.touch_zones = None;
    }
    // Widgets HUD déclaratifs (`Scene::hud_widgets`) : visibles en Play comme en
    // Édition (via 👁 Aperçu HUD) — même logique que `hud_preview_overlays`
    // ci-dessus pour les overlays historiques.
    if *playing || hud_preview.open {
        let values = HudWidgetValues {
            health: hud_health.unwrap_or(1.0),
            score,
            kills,
            wave,
            deaths,
            run_time,
            hud_texts,
        };
        actions.hud_clicks = hud_widgets(root.ctx(), play_rect, scene, &values, hud_image_cache);
    }
}

/// Modales bloquantes de confirmation (quitter/fermer un projet avec des
/// modifications non sauvegardées, proposer la restauration d'un autosave) —
/// extraites de `build_ui` (roadmap post-audit 2026-08-29, item 2.1) : bloc
/// entièrement autonome (aucun état partagé avec le reste de l'UI au-delà de
/// ces paramètres), rendu en overlay via `egui::Modal` donc sans incidence
/// sur l'ordre de mise en page des panneaux environnants.
#[allow(clippy::too_many_arguments)] // une modale par paramètre : chacune est un état distinct
fn confirmation_modals(
    root: &mut egui::Ui,
    confirm_quit: bool,
    confirm_close_project: bool,
    pending_autosave_recovery: Option<&std::path::Path>,
    autosave_summary: Option<&str>,
    autosave_fallback: bool,
    pending_switch_label: Option<&'static str>,
    open_error: &mut Option<String>,
    actions: &mut UiActions,
) {
    // Échec d'ouverture/création de projet (roadmap post-audit UX v2
    // 2026-09-04, 3.8) : le chemin et la cause restent lisibles jusqu'à
    // « OK » — un toast disparaît avant qu'on ait fini de le lire.
    if let Some(message) = open_error.clone() {
        let resp = egui::Modal::new(egui::Id::new("open-error")).show(root.ctx(), |ui| {
            ui.set_max_width(460.0);
            ui.heading("Ouverture impossible");
            ui.label(message);
            ui.separator();
            if ui.button("OK").clicked() {
                *open_error = None;
            }
        });
        if resp.should_close() {
            *open_error = None;
        }
    }

    // Changement de scène (Ouvrir, Nouveau projet, Démos, scène vide) demandé
    // alors que la scène est modifiée (roadmap post-audit UX 2026-09-04, 1.5) —
    // même triptyque que Quitter / Fermer le projet.
    if let Some(label) = pending_switch_label {
        let resp = egui::Modal::new(egui::Id::new("confirm-switch")).show(root.ctx(), |ui| {
            ui.set_max_width(380.0);
            ui.heading("Modifications non sauvegardées");
            ui.label(format!(
                "La scène a été modifiée depuis la dernière sauvegarde. \
                 Que faire avant de {label} ?"
            ));
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("💾  Enregistrer puis continuer").clicked() {
                    actions.switch_save = true;
                }
                if ui.button("🚪  Continuer sans enregistrer").clicked() {
                    actions.switch_discard = true;
                }
                if ui.button("Annuler").clicked() {
                    actions.switch_cancel = true;
                }
            });
        });
        if resp.should_close() {
            actions.switch_cancel = true;
        }
    }

    // Modale de fermeture avec modifications non sauvegardées (Phase C,
    // `sprint.19matin.md`) : affichée quand la fermeture (croix de la fenêtre ou
    // Fichier › Quitter) a été demandée alors que la scène est modifiée. Modale
    // bloquante plutôt que fenêtre : quitter est LA décision de la frame.
    if confirm_quit {
        let resp = egui::Modal::new(egui::Id::new("confirm-quit")).show(root.ctx(), |ui| {
            ui.set_max_width(360.0);
            ui.heading("Modifications non sauvegardées");
            ui.label(
                "La scène a été modifiée depuis la dernière sauvegarde. \
                 Que faire avant de quitter ?",
            );
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("💾  Enregistrer et quitter").clicked() {
                    actions.quit_save = true;
                }
                if ui.button("🚪  Quitter sans enregistrer").clicked() {
                    actions.quit_discard = true;
                }
                if ui.button("Annuler").clicked() {
                    actions.quit_cancel = true;
                }
            });
        });
        // Échap ou clic hors de la modale = Annuler.
        if resp.should_close() {
            actions.quit_cancel = true;
        }
    }

    // Modale « modifications non sauvegardées » avant de fermer un projet
    // (Sprint 4) — même mécanisme que `confirm_quit` ci-dessus, mais l'action
    // suivante est de revenir à l'état sans projet, pas de quitter
    // l'application (des champs et boutons distincts, pour ne jamais risquer
    // de faire quitter l'app en fermant simplement un projet).
    if confirm_close_project {
        let resp =
            egui::Modal::new(egui::Id::new("confirm-close-project")).show(root.ctx(), |ui| {
                ui.set_max_width(360.0);
                ui.heading("Modifications non sauvegardées");
                ui.label(
                    "La scène a été modifiée depuis la dernière sauvegarde. \
                 Que faire avant de fermer le projet ?",
                );
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("💾  Enregistrer et fermer").clicked() {
                        actions.close_project_save = true;
                    }
                    if ui.button("🚪  Fermer sans enregistrer").clicked() {
                        actions.close_project_discard = true;
                    }
                    if ui.button("Annuler").clicked() {
                        actions.close_project_cancel = true;
                    }
                });
            });
        if resp.should_close() {
            actions.close_project_cancel = true;
        }
    }

    // Modale de récupération après crash (Sprint 6) : posée une fois au
    // démarrage (`AppState::pending_autosave_recovery`) si un autosave est
    // postérieur à la dernière sauvegarde manuelle connue. Ignorer laisse la
    // scène de démarrage normale intacte — l'autosave reste sur disque
    // (rotation à 5, pas supprimé par un simple « Ignorer »).
    if let Some(path) = pending_autosave_recovery {
        let resp = egui::Modal::new(egui::Id::new("autosave-recovery")).show(root.ctx(), |ui| {
            ui.set_max_width(420.0);
            ui.heading("Travail non enregistré détecté");
            ui.label(
                "Une sauvegarde automatique plus récente que ta dernière sauvegarde \
                 manuelle a été trouvée (probablement après une fermeture inattendue). \
                 Veux-tu la restaurer ?",
            );
            ui.add_space(4.0);
            if let Some(summary) = autosave_summary {
                ui.label(summary);
            }
            // Le chemin brut n'apparaît plus (roadmap post-audit UX v2
            // 2026-09-04, 3.3) : il reste en infobulle pour qui veut aller
            // voir le fichier.
            if autosave_fallback {
                ui.colored_label(
                    egui::Color32::from_rgb(240, 180, 90),
                    "La sauvegarde la plus récente n'a pas pu être lue — voici la précédente.",
                );
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .button("♻  Restaurer")
                    .on_hover_text(format!("{}", path.display()))
                    .clicked()
                {
                    actions.restore_autosave = true;
                }
                if ui
                    .button("Ignorer")
                    .on_hover_text(
                        "Ne plus proposer cette sauvegarde automatique — une plus récente \
                         sera de nouveau proposée",
                    )
                    .clicked()
                {
                    actions.dismiss_autosave_recovery = true;
                }
            });
        });
        if resp.should_close() {
            actions.dismiss_autosave_recovery = true;
        }
    }
}

/// Nom court de la scène pour la barre d'état : le nom du fichier cible, ou
/// « Sans titre » sans fichier lié (roadmap post-audit UX v2 2026-09-04, 3.2 —
/// même règle que `AppState::display_scene_name` pour le titre de la fenêtre).
/// Réponse d'un sélecteur de fichiers refermé (roadmap post-audit UX v2
/// 2026-09-04, 6.1) : reproduit exactement ce que le sélecteur bloquant faisait
/// sur place — action `UiActions`, champ de l'objet, du panneau d'export ou du
/// formulaire « Nouveau projet ». Un objet disparu entre-temps (supprimé
/// pendant que le sélecteur était ouvert) est ignoré sans panique.
fn apply_dialog_result(
    target: DialogTarget,
    path: std::path::PathBuf,
    scene: &mut Scene,
    actions: &mut UiActions,
    export: &mut export::ExportPanel,
    panels: &mut Panels,
) {
    let text = path.to_string_lossy().into_owned();
    match target {
        DialogTarget::OpenSceneOrProject => {
            if crate::project::is_manifest_path(&path) {
                actions.open_project_path = Some(text);
            } else {
                actions.load_path = Some(text);
            }
        }
        DialogTarget::SaveAs => actions.save_path = Some(text),
        DialogTarget::OpenProjectFolder => actions.open_project_path = Some(text),
        DialogTarget::LocateRecent { forget } => {
            actions.forget_recent_project = Some(forget);
            actions.open_project_path = Some(text);
        }
        DialogTarget::ImportGltf => actions.import = Some(text),
        DialogTarget::ObjectTexture { index } => {
            if let Some(obj) = scene.objects.get_mut(index) {
                obj.texture = text;
            }
        }
        DialogTarget::ObjectAudio { index, normalize } => {
            if let Some(obj) = scene.objects.get_mut(index) {
                // Normalisation de loudness à l'import (Sprint 126) : mesure le
                // gain une fois ici plutôt qu'à chaque lecture — `1.0` (aucun
                // changement) si le fichier ne se lit pas encore ; `clip` pointe
                // dessus quand même, l'éditeur gère un chemin audio invalide.
                let gain = if normalize {
                    std::fs::read(&path)
                        .map(|bytes| crate::runtime::audio::normalize_gain(&bytes))
                        .unwrap_or(1.0)
                } else {
                    obj.audio.as_ref().map(|a| a.gain).unwrap_or(1.0)
                };
                let audio = obj
                    .audio
                    .get_or_insert_with(crate::scene::AudioSource::default);
                audio.clip = text;
                audio.gain = gain;
            }
        }
        DialogTarget::IosProfile => export.set_ios_profile(text),
        DialogTarget::ExportAsset(asset) => export.set_asset_path(asset, text),
        DialogTarget::NewProjectLocation => panels.new_project_location = Some(path),
    }
}

/// Fichier de disposition egui (positions/tailles des fenêtres flottantes,
/// largeur des panneaux, sections repliées) — roadmap post-audit UX v2
/// 2026-09-04, 6.4. À côté de `settings.json` ; `None` sans dossier applicatif.
/// Format RON comme eframe : la mémoire egui contient des maps à clés non
/// textuelles (`ViewportIdMap`), que serde_json refuse de sérialiser.
fn layout_path() -> Option<std::path::PathBuf> {
    Some(crate::assets::app_data_dir()?.join("editor_layout.ron"))
}

/// Restaure la disposition de la session précédente dans `ctx` (cf.
/// `layout_path`). Un fichier absent est le cas normal du premier lancement ;
/// un fichier illisible (autre version d'egui) est ignoré avec un avertissement
/// — la disposition par défaut reprend, rien n'est perdu d'important.
fn load_layout(ctx: &egui::Context) {
    let Some(path) = layout_path() else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    match ron::from_str::<egui::Memory>(&text) {
        Ok(memory) => ctx.memory_mut(|m| *m = memory),
        Err(e) => log::warn!(
            "Disposition de l'éditeur illisible ({}) : {e} — disposition par défaut.",
            path.display()
        ),
    }
}

impl Editor {
    /// Écrit la disposition egui courante (cf. `load_layout`) — à la fermeture
    /// et toutes les `LAYOUT_SAVE_INTERVAL`. Silencieux en cas d'échec
    /// d'écriture : un simple confort, pas une donnée utilisateur.
    fn save_layout(&mut self) {
        self.last_layout_save = crate::time_compat::Instant::now();
        let Some(path) = layout_path() else {
            return;
        };
        let text = match self.ctx.memory(ron::to_string) {
            Ok(text) => text,
            Err(e) => {
                // Une fois par session suffit : la disposition n'est qu'un confort.
                crate::log_buffer::warn_once(
                    "editor_layout",
                    &format!("Disposition de l'éditeur non enregistrable : {e}"),
                );
                return;
            }
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }
}

fn scene_display_name(save_target: Option<&str>) -> String {
    save_target
        .map(|target| {
            std::path::Path::new(target)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| target.to_string())
        })
        .unwrap_or_else(|| "Sans titre".to_string())
}

/// « il y a 3 min », « il y a 2 h 13 min », « il y a 5 jours » — pour la
/// modale d'autosave (roadmap post-audit UX 2026-09-04, 1.8).
fn human_age(secs: u64) -> String {
    const MIN: u64 = 60;
    const HOUR: u64 = 3600;
    const DAY: u64 = 86_400;
    if secs < MIN {
        "à l'instant".to_string()
    } else if secs < HOUR {
        format!("il y a {} min", secs / MIN)
    } else if secs < DAY {
        let h = secs / HOUR;
        let m = (secs % HOUR) / MIN;
        if m == 0 {
            format!("il y a {h} h")
        } else {
            format!("il y a {h} h {m:02} min")
        }
    } else {
        let d = secs / DAY;
        format!("il y a {d} jour{}", if d > 1 { "s" } else { "" })
    }
}

/// Résumé d'un fichier d'autosave : âge (date de modification) et nombre
/// d'objets (le fichier est une scène JSON). Tolérant : un fichier illisible
/// donne juste son âge, ou rien.
fn describe_autosave(path: &std::path::Path) -> String {
    let age = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
        .map(|d| human_age(d.as_secs()));
    let objects = crate::scene::Scene::load(&path.to_string_lossy())
        .ok()
        .map(|s| s.objects.len());
    match (age, objects) {
        (Some(age), Some(n)) => format!("Sauvegarde automatique {age} · {n} objets"),
        (Some(age), None) => format!("Sauvegarde automatique {age}"),
        (None, Some(n)) => format!("Sauvegarde automatique · {n} objets"),
        (None, None) => String::new(),
    }
}

/// Section « 🔗 Articulation » de l'inspecteur (analyse comparative 2026-09-04,
/// court terme) : expose `SceneObject::joint` — soudure, charnière ou rotule vers
/// un autre objet (par nom) ou vers le monde. Les sets de joints rapier existaient
/// sans jamais être remplis ; c'est ici qu'un créateur les remplit sans code.
/// Section « 🚶 Locomotion auto » de l'inspecteur (analyse comparative
/// 2026-09-04, blend 1D vitesse → idle/marche/course) : trois clips et deux
/// seuils de vitesse, le moteur mélange tout seul selon le déplacement mesuré —
/// cf. `scene::Locomotion`. Sans script, sans `obj.anim`.
fn locomotion_editor(
    ui: &mut egui::Ui,
    obj: &mut crate::scene::SceneObject,
    clip_names: &[String],
) {
    use crate::scene::{AnimationState, Locomotion};
    ui.collapsing("🚶 Locomotion auto (idle / marche / course)", |ui| {
        let mut enabled = obj
            .animation
            .as_ref()
            .is_some_and(|a| a.locomotion.is_some());
        ui.checkbox(&mut enabled, "Mélanger selon la vitesse")
            .on_hover_text(
                "Le clip joué et son fondu sont choisis chaque pas d'après la vitesse \
                 horizontale mesurée de l'objet : à l'arrêt = idle, à la vitesse de \
                 marche = marche pure, entre les deux = mélange, etc. Remplace \
                 obj.anim pour cet objet.",
            );
        match (enabled, obj.animation.as_mut()) {
            (false, Some(a)) => a.locomotion = None,
            (false, None) => {}
            (true, Some(a)) => {
                a.locomotion.get_or_insert_with(Locomotion::default);
            }
            (true, None) => {
                obj.animation = Some(AnimationState {
                    locomotion: Some(Locomotion::default()),
                    ..Default::default()
                });
            }
        }
        let Some(loco) = obj.animation.as_mut().and_then(|a| a.locomotion.as_mut()) else {
            return;
        };
        let pick = |ui: &mut egui::Ui, label: &str, id: &str, slot: &mut String| {
            ui.horizontal(|ui| {
                ui.label(label);
                egui::ComboBox::from_id_salt(id)
                    .selected_text(if slot.is_empty() {
                        "(aucun)"
                    } else {
                        slot.as_str()
                    })
                    .show_ui(ui, |ui| {
                        for name in clip_names {
                            if ui.selectable_label(slot == name, name).clicked() {
                                *slot = name.clone();
                            }
                        }
                    });
            });
        };
        pick(ui, "Idle", "loco_idle", &mut loco.idle);
        pick(ui, "Marche", "loco_walk", &mut loco.walk);
        pick(ui, "Course", "loco_run", &mut loco.run);
        ui.horizontal(|ui| {
            ui.label("Vitesse marche (m/s)");
            ui.add(
                egui::DragValue::new(&mut loco.walk_speed)
                    .speed(0.05)
                    .range(0.05..=20.0),
            );
            ui.label("course");
            ui.add(
                egui::DragValue::new(&mut loco.run_speed)
                    .speed(0.05)
                    .range(0.1..=30.0),
            );
        });
        ui.label(format!("Vitesse mesurée : {:.2} m/s", loco.speed));
    });
}

fn joint_editor(ui: &mut egui::Ui, obj: &mut crate::scene::SceneObject, other_names: &[String]) {
    use crate::scene::{Joint, JointKind};
    ui.collapsing("🔗 Articulation", |ui| {
        let mut enabled = obj.joint.is_some();
        ui.checkbox(&mut enabled, "Relier cet objet").on_hover_text(
            "Articulation physique rapier : soudure (lanterne sur un chariot), \
                 charnière (porte, pont-levis, pendule) ou rotule (chaîne). L'objet doit \
                 être Dynamique pour bouger ; la cible peut être n'importe quel objet, \
                 ou le monde (cible vide).",
        );
        if !enabled {
            obj.joint = None;
            return;
        }
        let joint = obj.joint.get_or_insert_with(Joint::default);
        ui.horizontal(|ui| {
            ui.label("Type");
            for kind in [JointKind::Fixed, JointKind::Revolute, JointKind::Spherical] {
                ui.selectable_value(&mut joint.kind, kind, kind.label());
            }
        });
        ui.horizontal(|ui| {
            ui.label("Cible");
            let current = if joint.target.is_empty() {
                "(monde)".to_string()
            } else {
                joint.target.clone()
            };
            egui::ComboBox::from_id_salt("inspector_joint_target")
                .selected_text(&current)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(joint.target.is_empty(), "(monde)")
                        .clicked()
                    {
                        joint.target.clear();
                    }
                    for name in other_names {
                        if ui.selectable_label(&joint.target == name, name).clicked() {
                            joint.target = name.clone();
                        }
                    }
                });
        })
        .response
        .on_hover_text(
            "Objet auquel s'attacher (par nom, premier trouvé) — vide = ancré dans le vide, \
             comme un pendule accroché au plafond.",
        );
        ui.horizontal(|ui| {
            ui.label("Ancre (locale)");
            ui.add(
                egui::DragValue::new(&mut joint.anchor.x)
                    .speed(0.05)
                    .prefix("x "),
            );
            ui.add(
                egui::DragValue::new(&mut joint.anchor.y)
                    .speed(0.05)
                    .prefix("y "),
            );
            ui.add(
                egui::DragValue::new(&mut joint.anchor.z)
                    .speed(0.05)
                    .prefix("z "),
            );
        })
        .response
        .on_hover_text(
            "Point d'attache sur cet objet, en unités du mesh avant échelle (le haut d'un \
             cube est y = 0.5).",
        );
        if joint.kind != JointKind::Fixed {
            ui.horizontal(|ui| {
                ui.label(if joint.target.is_empty() {
                    "Ancre (monde)"
                } else {
                    "Ancre cible"
                });
                ui.add(
                    egui::DragValue::new(&mut joint.target_anchor.x)
                        .speed(0.05)
                        .prefix("x "),
                );
                ui.add(
                    egui::DragValue::new(&mut joint.target_anchor.y)
                        .speed(0.05)
                        .prefix("y "),
                );
                ui.add(
                    egui::DragValue::new(&mut joint.target_anchor.z)
                        .speed(0.05)
                        .prefix("z "),
                );
            })
            .response
            .on_hover_text(
                "Point d'attache côté cible (repère local de la cible, ou coordonnées monde \
                 sans cible).",
            );
        }
        if joint.kind == JointKind::Revolute {
            ui.horizontal(|ui| {
                ui.label("Axe");
                ui.add(
                    egui::DragValue::new(&mut joint.axis.x)
                        .speed(0.05)
                        .prefix("x "),
                );
                ui.add(
                    egui::DragValue::new(&mut joint.axis.y)
                        .speed(0.05)
                        .prefix("y "),
                );
                ui.add(
                    egui::DragValue::new(&mut joint.axis.z)
                        .speed(0.05)
                        .prefix("z "),
                );
            })
            .response
            .on_hover_text("Axe de la charnière, dans le repère de cet objet.");
            let mut limited = joint.limits.is_some();
            ui.checkbox(&mut limited, "Butées (°)");
            if limited {
                let lim = joint.limits.get_or_insert([-90.0, 90.0]);
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut lim[0]).speed(1.0).prefix("min "));
                    ui.add(egui::DragValue::new(&mut lim[1]).speed(1.0).prefix("max "));
                });
            } else {
                joint.limits = None;
            }
        }
    });
}

fn transform_editor(ui: &mut egui::Ui, t: &mut Transform) {
    ui.label("Position");
    ui.horizontal(|ui| {
        ui.add(
            egui::DragValue::new(&mut t.position.x)
                .speed(0.05)
                .prefix("x "),
        );
        ui.add(
            egui::DragValue::new(&mut t.position.y)
                .speed(0.05)
                .prefix("y "),
        );
        ui.add(
            egui::DragValue::new(&mut t.position.z)
                .speed(0.05)
                .prefix("z "),
        );
    });

    // rotation éditée en degrés via les angles d'Euler — canonicalisés : sans ça,
    // un yaw au-delà de ±90° s'affiche (±180, 180−y, ±180) et éditer un seul champ
    // recompose la rotation avec les flips (cf. `scene::canonical_euler_xyz`).
    let (mut rx, mut ry, mut rz) = crate::scene::canonical_euler_xyz(t.rotation);
    rx = rx.to_degrees();
    ry = ry.to_degrees();
    rz = rz.to_degrees();
    ui.label("Rotation (°)");
    let mut changed = false;
    ui.horizontal(|ui| {
        changed |= ui
            .add(egui::DragValue::new(&mut rx).speed(1.0).prefix("x "))
            .changed();
        changed |= ui
            .add(egui::DragValue::new(&mut ry).speed(1.0).prefix("y "))
            .changed();
        changed |= ui
            .add(egui::DragValue::new(&mut rz).speed(1.0).prefix("z "))
            .changed();
    });
    if changed {
        t.rotation = Quat::from_euler(
            EulerRot::XYZ,
            rx.to_radians(),
            ry.to_radians(),
            rz.to_radians(),
        );
    }

    ui.label("Échelle");
    ui.horizontal(|ui| {
        ui.add(
            egui::DragValue::new(&mut t.scale.x)
                .speed(0.05)
                .prefix("x "),
        );
        ui.add(
            egui::DragValue::new(&mut t.scale.y)
                .speed(0.05)
                .prefix("y "),
        );
        ui.add(
            egui::DragValue::new(&mut t.scale.z)
                .speed(0.05)
                .prefix("z "),
        );
    });
}

#[cfg(test)]
mod tests {

    /// Roadmap 6.1 : la réponse d'un sélecteur asynchrone produit exactement
    /// l'action ou la mutation que le sélecteur bloquant faisait sur place.
    #[test]
    fn dialog_results_become_the_same_actions_as_the_old_blocking_pickers() {
        let mut scene = Scene::default();
        scene.objects.push(crate::scene::SceneObject {
            name: "Cube".into(),
            ..Default::default()
        });
        let mut actions = UiActions::default();
        let mut export = export::ExportPanel::new();
        let mut panels = Panels::default();
        let p = |s: &str| std::path::PathBuf::from(s);

        apply_dialog_result(
            DialogTarget::OpenSceneOrProject,
            p("/tmp/x/scene.json"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );
        assert_eq!(actions.load_path.as_deref(), Some("/tmp/x/scene.json"));
        apply_dialog_result(
            DialogTarget::OpenSceneOrProject,
            p("/tmp/x/project.rusteegear.json"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );
        assert_eq!(
            actions.open_project_path.as_deref(),
            Some("/tmp/x/project.rusteegear.json")
        );
        apply_dialog_result(
            DialogTarget::LocateRecent {
                forget: "/old".into(),
            },
            p("/new"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );
        assert_eq!(actions.forget_recent_project.as_deref(), Some("/old"));
        assert_eq!(actions.open_project_path.as_deref(), Some("/new"));
        apply_dialog_result(
            DialogTarget::SaveAs,
            p("/tmp/out.json"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );
        assert_eq!(actions.save_path.as_deref(), Some("/tmp/out.json"));
        apply_dialog_result(
            DialogTarget::ImportGltf,
            p("/tmp/m.glb"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );
        assert_eq!(actions.import.as_deref(), Some("/tmp/m.glb"));

        // Champs d'objet, y compris un index disparu (aucune panique).
        apply_dialog_result(
            DialogTarget::ObjectTexture { index: 0 },
            p("/tmp/t.png"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );
        assert_eq!(scene.objects[0].texture, "/tmp/t.png");
        apply_dialog_result(
            DialogTarget::ObjectAudio {
                index: 0,
                normalize: true,
            },
            p("/tmp/absent.wav"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );
        let audio = scene.objects[0].audio.as_ref().expect("clip posé");
        assert_eq!(audio.clip, "/tmp/absent.wav");
        assert_eq!(audio.gain, 1.0, "fichier illisible : gain neutre");
        apply_dialog_result(
            DialogTarget::ObjectTexture { index: 42 },
            p("/tmp/t.png"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );

        // Panneau d'export et formulaire de projet.
        apply_dialog_result(
            DialogTarget::IosProfile,
            p("/tmp/dev.mobileprovision"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );
        assert_eq!(export.config().ios_profile, "/tmp/dev.mobileprovision");
        apply_dialog_result(
            DialogTarget::ExportAsset(file_dialogs::ExportAsset::Splash),
            p("/tmp/splash.png"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );
        assert_eq!(export.config().splash_path, "/tmp/splash.png");
        apply_dialog_result(
            DialogTarget::NewProjectLocation,
            p("/tmp/projets"),
            &mut scene,
            &mut actions,
            &mut export,
            &mut panels,
        );
        assert_eq!(panels.new_project_location, Some(p("/tmp/projets")));
    }

    /// Roadmap 6.4 : la mémoire egui (fenêtres, panneaux) fait l'aller-retour
    /// par le format du fichier de disposition — serde_json, lui, refuse ses
    /// maps à clés non textuelles, d'où RON.
    #[test]
    fn egui_memory_round_trips_through_the_layout_format() {
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(egui::RawInput::default(), |root| {
            egui::Window::new("Fenêtre test")
                .default_pos([120.0, 80.0])
                .show(root.ctx(), |ui| {
                    ui.label("x");
                });
        });
        let text = ctx
            .memory(ron::to_string)
            .expect("mémoire egui sérialisable en RON");
        let back: egui::Memory = ron::from_str(&text).expect("mémoire egui relisible");
        let id = egui::Id::new("Fenêtre test");
        assert_eq!(
            back.area_rect(id).map(|r| r.min),
            ctx.memory(|m| m.area_rect(id).map(|r| r.min)),
            "la position de la fenêtre survit à l'aller-retour"
        );
    }

    /// Roadmap 3.2 : sans fichier lié, la barre d'état dit « Sans titre ».
    #[test]
    fn scene_display_name_falls_back_to_sans_titre() {
        assert_eq!(super::scene_display_name(None), "Sans titre");
        assert_eq!(
            super::scene_display_name(Some("/tmp/projet/scenes/main.scene.json")),
            "main.scene.json"
        );
    }

    #[test]
    fn human_age_reads_like_french_relative_time() {
        assert_eq!(super::human_age(5), "à l'instant");
        assert_eq!(super::human_age(3 * 60 + 7), "il y a 3 min");
        assert_eq!(super::human_age(2 * 3600 + 13 * 60), "il y a 2 h 13 min");
        assert_eq!(super::human_age(3 * 3600), "il y a 3 h");
        assert_eq!(super::human_age(86_400), "il y a 1 jour");
        assert_eq!(super::human_age(5 * 86_400 + 100), "il y a 5 jours");
    }
    use super::*;
    use hud::roster_display_order;

    /// Le tableau des joueurs (👥) classe par frags décroissants, frags
    /// inconnus (avant premier snapshot) comptés 0, et conserve l'ordre
    /// d'origine à égalité (tri stable ⇒ soi-même reste devant).
    #[test]
    fn roster_trie_par_frags_decroissants() {
        let roster: Vec<RosterEntry> = vec![
            ("Vous".into(), Some(1.0), Some(2), true),
            ("Alice".into(), Some(0.5), Some(5), false),
            ("Bob".into(), None, None, false),
            ("Chloé".into(), Some(0.2), Some(2), false),
        ];
        let ordered: Vec<&str> = roster_display_order(&roster)
            .iter()
            .map(|(name, _, _, _)| name.as_str())
            .collect();
        assert_eq!(ordered, ["Alice", "Vous", "Chloé", "Bob"]);
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-sibling-binary")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("création du dossier de test");
        dir
    }

    /// Sprint 7 : un dossier sans le binaire attendu doit être refusé avec un
    /// message actionnable (nom du binaire + commande de build), pas un
    /// `panic` ni une erreur bas niveau opaque.
    #[test]
    fn sibling_binary_path_in_reports_a_clear_error_when_missing() {
        let dir = temp_dir("binaire-absent");
        let err = sibling_binary_path_in(&dir, "server").expect_err("binaire absent");
        assert!(err.contains("server"), "message obtenu : {err}");
        assert!(
            err.contains("cargo build --bin server"),
            "message obtenu : {err}"
        );
    }

    #[test]
    fn sibling_binary_path_in_finds_an_existing_file() {
        let dir = temp_dir("binaire-present");
        let bin_name = if cfg!(windows) {
            "server.exe"
        } else {
            "server"
        };
        std::fs::write(dir.join(bin_name), b"faux binaire").unwrap();
        let found = sibling_binary_path_in(&dir, "server").expect("le binaire doit être trouvé");
        assert_eq!(found, dir.join(bin_name));
    }

    /// Sprint 7 (7.4) : `wait_for_tcp_port` doit détecter un port qui accepte
    /// déjà des connexions, sans attendre tout le timeout demandé.
    #[test]
    fn wait_for_tcp_port_detects_an_already_listening_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("liaison de test");
        let addr = listener.local_addr().unwrap().to_string();
        // Le listener doit rester vivant pendant l'appel — sinon le port
        // pourrait ne plus accepter entre le bind et la vérification.
        let started = std::time::Instant::now();
        assert!(wait_for_tcp_port(&addr, std::time::Duration::from_secs(5)));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "un port déjà à l'écoute doit être détecté sans attendre le timeout complet"
        );
        drop(listener);
    }

    #[test]
    fn wait_for_tcp_port_gives_up_after_the_timeout_on_a_closed_port() {
        // Port choisi puis immédiatement libéré : personne n'écoute dessus.
        let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("liaison de sonde");
        let addr = probe.local_addr().unwrap().to_string();
        drop(probe);

        let started = std::time::Instant::now();
        assert!(!wait_for_tcp_port(
            &addr,
            std::time::Duration::from_millis(300)
        ));
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(300),
            "doit attendre au moins le timeout demandé avant d'abandonner"
        );
    }
}
