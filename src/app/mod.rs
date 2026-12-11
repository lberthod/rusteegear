//! État applicatif **sans dépendance GPU** : scène, sélection, caméra, mode Play,
//! interaction pointeur. Le `Renderer` consomme cet état pour dessiner.

pub mod ability_hud;
pub mod ai;
pub mod asset_ops;
mod autosave;
pub mod boss;
pub mod boss2;
pub mod build_config;
mod combat;
mod console;
mod debug_draw;
pub mod demo_registry;
mod demos;
mod fireball;
mod health;
pub mod input;
mod inventory;
pub mod locale;
pub mod multiplayer;
pub mod network_client;
mod persistence;
mod picking;
pub mod race;
#[cfg(not(target_arch = "wasm32"))]
pub mod scripting;
pub mod world_labels;
// Backend Lua du player web (Sprint 137) : symétrique de `scripting` (mlua, natif),
// sur `rilua` (pur Rust, compile aussi nativement — `cfg(test)` en plus de wasm32
// permet les tests différentiels contre `mlua`, cf. `scripting_web::tests`).
mod creature_attack;
// Contexte de tick partagé par les deux backends Lua (mode plateformer 2D).
pub(crate) mod script_ctx;
// Pose corporelle (MediaPipe) poussée par la page web, exposée à Lua (`pose`).
pub mod pose;
#[cfg(any(target_arch = "wasm32", test))]
mod scripting_web;
mod selection;
pub mod settings;
pub mod shortcuts;
mod simulation;
pub mod touch;

use combat::{AttackCharge, AttackProjectile};

use crate::time_compat::Instant;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, channel};

use glam::{Quat, Vec3};
#[cfg(not(target_arch = "wasm32"))]
use mlua::Lua;
#[cfg(target_arch = "wasm32")]
use rilua::LuaApiMut;

use crate::gfx::camera::OrbitCamera;
use crate::gfx::mesh::MeshData;
use crate::scene::{
    GameCamera, ImportedMesh, MeshKind, MobileControls, PointLight, Scene, SceneObject, Transform,
};

/// Instantané léger de la scène pour l'undo/redo : objets + lumières (ponctuelles
/// **et** directionnelle/ambiante) + ciel + caméra de jeu + contrôles + groupes +
/// HUD (disposition et widgets) + la **liste** des meshes importés (roadmap
/// post-audit UX v2 2026-09-04, 3.5 — avant, annuler ne rendait ni la lumière,
/// ni le ciel, ni le HUD, et un Cmd+Z après « Nouvelle scène » ressuscitait des
/// objets dont le mesh importé avait disparu). Les géométries elles-mêmes
/// (lourdes) ne sont pas copiées : seules leurs références sérialisables
/// (`ImportedRecord`) le sont, et `restore` ne recharge depuis le disque que ce
/// qui manque réellement.
#[derive(Clone)]
pub(crate) struct SceneSnapshot {
    objects: Vec<SceneObject>,
    groups: Vec<String>,
    point_lights: Vec<PointLight>,
    light: crate::scene::Light,
    sky: crate::scene::Sky,
    mobile: MobileControls,
    camera_follow: bool,
    game_camera: Option<GameCamera>,
    hud_layout: crate::scene::HudLayout,
    hud_widgets: Vec<crate::scene::HudWidget>,
    imported: Vec<ImportedRecord>,
}

/// Référence sérialisable d'un mesh importé (les champs que `Scene::save`
/// écrit, cf. `ImportedMesh`) — suffisante pour reconstruire la liste
/// `Scene::imported` à l'identique, en réutilisant les géométries déjà en
/// mémoire quand elles existent encore.
#[derive(Clone, PartialEq)]
pub(crate) struct ImportedRecord {
    name: String,
    path: String,
    notifies: HashMap<String, Vec<(f32, String)>>,
}

impl ImportedRecord {
    fn of(m: &ImportedMesh) -> Self {
        Self {
            name: m.name.clone(),
            path: m.path.clone(),
            notifies: m.notifies.clone(),
        }
    }

    fn matches(&self, m: &ImportedMesh) -> bool {
        self.name == m.name && self.path == m.path && self.notifies == m.notifies
    }
}

impl SceneSnapshot {
    pub(crate) fn capture(s: &Scene) -> Self {
        Self {
            objects: s.objects.clone(),
            groups: s.groups.clone(),
            point_lights: s.point_lights.clone(),
            light: s.light,
            sky: s.sky,
            mobile: s.mobile.clone(),
            camera_follow: s.camera_follow,
            game_camera: s.game_camera,
            hud_layout: s.hud_layout,
            hud_widgets: s.hud_widgets.clone(),
            imported: s.imported.iter().map(ImportedRecord::of).collect(),
        }
    }

    /// Restaure l'instantané. Renvoie `true` si la liste des meshes importés a
    /// changé — l'appelant doit alors poser `imported_dirty` pour que le
    /// renderer reconstruise ses meshes GPU.
    fn restore(self, s: &mut Scene) -> bool {
        s.objects = self.objects;
        s.groups = self.groups;
        s.point_lights = self.point_lights;
        s.light = self.light;
        s.sky = self.sky;
        s.mobile = self.mobile;
        s.camera_follow = self.camera_follow;
        s.game_camera = self.game_camera;
        s.hud_layout = self.hud_layout;
        s.hud_widgets = self.hud_widgets;
        restore_imported(self.imported, s)
    }
}

/// Ramène `scene.imported` à la liste `records` (cf. `SceneSnapshot::restore`).
/// Les meshes encore présents (même nom + chemin) sont déplacés tels quels —
/// aucune relecture de fichier pour un simple « annuler l'import » ; seuls les
/// meshes absents (ex. annuler « Nouvelle scène ») sont rechargés depuis leur
/// chemin, comme le ferait `Scene::reload_imported` à l'ouverture. Renvoie
/// `false` (rien touché) si la liste est déjà identique.
fn restore_imported(records: Vec<ImportedRecord>, s: &mut Scene) -> bool {
    let unchanged = records.len() == s.imported.len()
        && records.iter().zip(&s.imported).all(|(r, m)| r.matches(m));
    if unchanged {
        return false;
    }
    let mut old: Vec<Option<ImportedMesh>> = std::mem::take(&mut s.imported)
        .into_iter()
        .map(Some)
        .collect();
    let mut rebuilt = Vec::with_capacity(records.len());
    for record in records {
        let reused = old
            .iter_mut()
            .find(|slot| {
                slot.as_ref()
                    .is_some_and(|m| m.name == record.name && m.path == record.path)
            })
            .and_then(Option::take);
        let mut mesh = match reused {
            Some(m) => m,
            None => {
                let mut m = ImportedMesh {
                    name: record.name,
                    path: record.path,
                    ..Default::default()
                };
                match crate::scene::import::load_gltf(&m.path) {
                    Ok((data, min, max)) => {
                        m.data = data;
                        m.aabb_min = min;
                        m.aabb_max = max;
                    }
                    Err(e) => log::error!(
                        "Rechargement de {} échoué : {e} — l'objet restera sans géométrie.",
                        m.path
                    ),
                }
                m.load_skinning();
                m
            }
        };
        mesh.notifies = record.notifies;
        rebuilt.push(mesh);
    }
    s.imported = rebuilt;
    s.ensure_default_animations();
    true
}

/// Résultat d'un import glTF effectué en thread de fond, avec le chemin
/// demandé (pour retirer « Import de X… » de la barre d'état même en cas
/// d'échec, roadmap post-audit UX v2 2026-09-04, 6.2).
type ImportResult = (String, Result<(String, MeshData, Vec3, Vec3), String>);

/// Résultat d'une ouverture de projet en thread de fond (roadmap 6.1) :
/// projet + scène de démarrage chargée, ou `(dossier, erreur)`.
pub type ProjectOpenResult =
    Result<(crate::project::ProjectRoot, Scene), (std::path::PathBuf, String)>;

/// Rectangle `(x, y, largeur, hauteur)` d'un écran de téléphone (ratio 1080×2340,
/// ≈ 19.5:9) centré dans une zone `width × height`, avec une petite marge.
/// Sert à l'« Aperçu mobile » : même calcul en pixels (viewport GPU) et en points (UI egui).
pub fn device_rect(width: f32, height: f32, portrait: bool) -> (f32, f32, f32, f32) {
    let ar = if portrait {
        1080.0 / 2340.0
    } else {
        2340.0 / 1080.0
    };
    let margin = 0.94;
    let mut w = width * margin;
    let mut h = w / ar;
    if h > height * margin {
        h = height * margin;
        w = h * ar;
    }
    ((width - w) * 0.5, (height - h) * 0.5, w, h)
}

/// Manettes vues par `gilrs` pour le panneau « 🎮 Manettes » du mode Player :
/// nom et joueur attribué (1 ou 2 ; 0 = pas encore attribué).
#[derive(Default, Clone, PartialEq, Debug)]
pub struct GamepadHudInfo {
    pub pads: Vec<(String, u8)>,
    /// Aucun backend manette (`RUSTEEGEAR_NO_GAMEPAD`, ou plateforme sans).
    pub unavailable: bool,
}

/// État des contrôles tactiles produit par l'overlay UI et lu par les scripts Lua.
#[derive(Default, Clone)]
pub struct PlayerInput {
    /// Axe du joystick virtuel, chaque composante dans [-1, 1].
    pub joy: (f32, f32),
    /// Commandes de conduite de HerRoad (manette/clavier), cf. `race::RaceInput`.
    pub race: race::RaceInput,
    /// Boutons actuellement pressés (par nom).
    pub buttons: std::collections::HashSet<String>,
    /// Inclinaison (gyroscope/accéléromètre), chaque composante dans [-1, 1].
    /// Desktop : simulée aux flèches du clavier ; mobile : capteur natif (à brancher).
    pub tilt: (f32, f32),
    /// Déplacement clavier (ordinateur), relatif à la caméra : flèches **et** WASD
    /// (les deux jeux de touches sont équivalents depuis le passage au style
    /// « action moderne » — stick gauche/WASD = intention de déplacement relative
    /// à la caméra, le personnage tourne ensuite tout seul vers cette direction,
    /// cf. `AppState::advance_play`) ; chaque composante dans [-1, 1].
    pub key_move: (f32, f32),
    /// Élévation caméra libre (Espace = monte, C = descend), cf. `AppState::fly_cam`
    /// et `AppState::update_fly_cam` — sans effet ailleurs.
    pub fly_vertical: f32,
    /// Rotation clavier « tank » (A/D) : -1 = tourne à droite (A), +1 = tourne à
    /// gauche (D) — indépendante de la caméra, contrairement à `key_move`. Cf.
    /// `AppState::advance_play`.
    pub key_turn: f32,
    /// Avance/recul clavier « tank » (W/S), le long de l'orientation *actuelle* du
    /// personnage plutôt que de la caméra : +1 = W (avance), -1 = S (recul).
    pub key_thrust: f32,
    /// Avance/recul « tank » du **pavé tactile W/A/S/D** (cf. l'overlay mobile,
    /// `editor::mobile_overlay`) : canal séparé de `key_thrust` pour que le pavé
    /// (réécrit chaque frame, 0 au relâchement) n'écrase jamais l'état clavier,
    /// tenu par événements — les deux se cumulent via `thrust()`.
    pub touch_thrust: f32,
    /// Rotation « tank » du pavé tactile (A/D) — même principe que `touch_thrust`.
    pub touch_turn: f32,
    /// Glissé du doigt sur la moitié droite de l'écran (roadmap post-audit UX
    /// 2026-09-04, 2.4) : delta en points depuis la frame précédente, consommé
    /// une fois par frame par la caméra de suivi (`update_effects`) — yaw sur
    /// x, tangage sur y. Réécrit chaque frame par `editor::mobile_overlay`
    /// (souris / aperçu éditeur) ou **cumulé** par `lib.rs` entre deux frames
    /// (doigts suivis, roadmap post-audit UX v2 2026-09-04, 5.1 ; souris
    /// capturée, 5.6) — consommé et remis à zéro par `update_effects`.
    pub touch_look: (f32, f32),
    /// Stick flottant en cours (roadmap post-audit UX v2 2026-09-04, 5.2) :
    /// centre posé au contact, position du doigt — `None` sans doigt. Écrit
    /// par `lib.rs` (doigt suivi) ou par `editor::mobile_overlay` (souris),
    /// lu par le HUD pour dessiner le stick là où le pouce s'est posé.
    pub touch_stick: Option<touch::TouchStick>,
    /// Zones tactiles de la dernière frame dessinée (roadmap v2 5.1), publiées
    /// par `editor::mobile_overlay` pour que `lib.rs` donne son rôle à chaque
    /// doigt qui se pose — `None` tant que l'overlay n'a pas été dessiné.
    pub touch_zones: Option<touch::TouchZones>,
    /// Stick gauche de la manette, zone morte + croix directionnelle déjà
    /// résolues (cf. `input::resolve_gamepad_input`) : déplacement **relatif à
    /// la caméra**, comme `joy`/`key_move`, cumulé avec eux avant
    /// `camera_relative_move` (style « action moderne » — stick gauche =
    /// intention de déplacement, le personnage tourne tout seul vers la
    /// direction résultante). Chaque composante dans [-1, 1].
    pub gamepad_move: (f32, f32),
    /// Axe horizontal du stick droit de la manette, zone morte déjà appliquée :
    /// orbite librement la caméra de jeu (`AppState::advance_play`), indépendant
    /// du personnage — stick droit = caméra, comme dans un TPS moderne. Sans
    /// manette, reste à 0 — aucun effet.
    pub gamepad_yaw: f32,
    /// Tangage caméra du stick droit de la manette (axe vertical, zone morte
    /// déjà appliquée) : consommé par la caméra de suivi (`update_effects`),
    /// stick vers le haut = regarder vers le haut. Sans manette, `gamepad_pitch`
    /// reste à 0 — aucun effet.
    pub gamepad_pitch: f32,
    /// Saut clavier (Espace) maintenu enfoncé.
    pub jump: bool,
    /// Attaque clavier (J) maintenue enfoncée.
    pub attack: bool,
    /// Tir de boule de feu clavier (K) maintenu enfoncé — cf. `app::fireball` ;
    /// le pendant tactile est le bouton nommé `Controller::fire_button`.
    pub fire: bool,
    /// Soin clavier (H) maintenu enfoncé — cf. `app::health` ; le pendant
    /// tactile est le bouton nommé `Controller::heal_button`. Sans effet en
    /// solo (pas d'allié) : n'a d'effet réel qu'en ligne, résolu côté serveur.
    pub heal: bool,
    /// Changement d'arme manette (Sprint 110) maintenu enfoncé — le cycle se
    /// déclenche sur le front montant dans `update_fireballs`, comme le bouton
    /// tactile `Controller::weapon_button` ; les pendants clavier (1/2/3)
    /// sélectionnent directement sans passer par cet état.
    pub weapon_cycle: bool,
    /// Bouclier clavier (14 septembre 2026, kit de capacités 1-2-3-4 de
    /// `Scene::ability_bar`, touche 2 par défaut) maintenu enfoncé — cf.
    /// `app::health::BLOCK_DAMAGE_MULT`. Sans effet tant que la scène n'a pas
    /// `ability_bar` (aucune régression pour les autres démos).
    pub block: bool,
    /// Ruée clavier (capacité 4, touche 4 par défaut) maintenue enfoncée — cf.
    /// `AppState::resolve_dash`. Comme `attack`/`fire`, un maintien redéclenche
    /// une ruée à chaque recharge écoulée (pas de détection de front montant).
    pub dash: bool,
}

impl PlayerInput {
    /// Avance/recul « tank » effectif : clavier (W/S) + pavé tactile, borné à [-1, 1].
    /// Toute la logique (prédiction locale `sim_step` **et** envoi réseau
    /// `network_move_axes`) passe par ici — mêmes contrôles au clavier, au tactile
    /// (APK) et en aperçu mobile desktop, sans qu'aucune source n'écrase l'autre.
    pub fn thrust(&self) -> f32 {
        (self.key_thrust + self.touch_thrust).clamp(-1.0, 1.0)
    }

    /// Rotation « tank » effective : pavé tactile mobile (`touch_turn`) + toute
    /// source externe qui pilote encore `key_turn` directement (pont de pilotage,
    /// cf. `pilot.rs`) — le clavier de bureau (A/D) n'y contribue plus depuis le
    /// passage au style « action moderne » (WASD alimente `key_move`, cf. `lib.rs`).
    pub fn turn(&self) -> f32 {
        (self.key_turn + self.touch_turn).clamp(-1.0, 1.0)
    }
}

/// Résultat d'une connexion Firebase en arrière-plan (`request_firebase_auth`) :
/// `(uid, id_token, xp cumulée si lisible)` — l'XP alimente la bannière
/// « palier atteint » (GDD §8.2), `None` si la lecture de progression échoue.
type FirebaseAuthResult = Result<(String, String, Option<u32>), String>;

/// État purement cosmétique des retours visuels HUD/caméra (flashs, secousse,
/// bannières de vague/palier/allié à terre) — regroupé hors de `AppState`
/// (roadmap post-audit 2026-08-29, vague 2.3) car aucun de ces champs ne
/// pilote de logique de jeu : ils partagent tous le même patron « intensité
/// 1 = pic, décroît vers 0 (ou compteur associé), lu uniquement par le rendu
/// HUD/caméra ».
#[derive(Default)]
pub struct FxState {
    /// Intensité (1 = pic, décroît vers 0) du flash de dégâts (vignette rouge HUD),
    /// déclenché quand `hud_health` baisse. Purement cosmétique (retour de coup).
    pub damage_flash: f32,
    /// Intensité (1 = pic, décroît vers 0) du recul caméra à l'encaissement d'un
    /// coup (secousse brève) — même déclencheurs que `damage_flash`, décroissance
    /// séparée pour pouvoir ajuster l'un sans l'autre (Sprint 1, `sprint10audit.md`).
    pub camera_shake: f32,
    /// Coupe le recul caméra calculé par `camera_shake_offset` sans toucher
    /// `camera_shake` lui-même — persisté dans `Settings::reduce_shake`
    /// (PHASE I Sprint 1, accessibilité §16.6).
    pub reduce_shake: bool,
    /// Sensibilité souris de la caméra en Play (`Settings::mouse_sensitivity`,
    /// roadmap post-audit UX 2026-09-04, 2.7).
    pub mouse_sensitivity: f32,
    /// Intensité (1 = pic, décroît vers 0) de la bannière « allié à terre »,
    /// déclenchée par `GameEvent::PlayerDown` d'un **autre** joueur réseau
    /// (GDD §5.3 : « la mort d'un allié est un événement de groupe » — jusqu'ici
    /// seule notre propre mort déclenchait un retour, `network_client.rs`).
    pub ally_down_flash: f32,
    /// Intensité (1 = pic, décroît vers 0) de l'effet 3D d'attaque : téléporte et affiche
    /// brièvement l'objet `is_attack_fx` sur la cible touchée (rend le coup lisible).
    pub attack_flash: f32,
    /// Intensité (1 = pic, décroît vers 0) de la bannière de vague (Phase H,
    /// Sprint 2, GDD §17.2), déclenchée par `GameEvent::WaveStart` — même
    /// mécanisme que `ally_down_flash`.
    pub wave_banner_flash: f32,
    /// Numéro de la vague annoncée par la dernière `GameEvent::WaveStart`
    /// reçue, affiché tant que `wave_banner_flash > 0`.
    pub wave_banner_wave: u32,
    /// Intensité (1 = pic, décroît vers 0) de la bannière « palier atteint »
    /// (GDD §8.2/§17 : un palier = un déblocage nommé, affiché au moment où
    /// il tombe) — armée par `check_palier_atteint` à la réception du résumé
    /// de fin de manche, même mécanisme que `wave_banner_flash`.
    pub palier_flash: f32,
    /// Niveau-palier annoncé par la bannière ci-dessus (3, 6 ou 10), affiché
    /// tant que `palier_flash > 0`.
    pub palier_level: u32,
}

/// Panneaux « Multijoueur » alimentés par des requêtes en arrière-plan (chat,
/// classement, présence en ligne) — regroupés hors de `AppState` (roadmap
/// post-audit 2026-08-29, vague 2.3, lot 2) car les trois partagent la même
/// forme (donnée affichée + drapeau "requête en cours" + canal
/// `Sender`/`Receiver` d'un thread de fond) et ne sont lus que par la fenêtre
/// Multijoueur de l'éditeur / le HUD réseau.
/// État de la connexion Firebase du joueur local (sign in/up, uid, jeton) —
/// regroupé hors de `AppState` (roadmap post-audit 2026-08-29, vague 2.3,
/// lot 3) : mêmes 3 fichiers d'utilisation que `NetPanelsState`
/// (`app/mod.rs`, `app/network_client.rs`), même patron requête en
/// arrière-plan (busy + canal `Sender`/`Receiver`) que les panneaux
/// Multijoueur, mais distinct par le domaine (identité, pas affichage). Noms
/// de champs conservés à l'identique (préfixe `firebase_`, redondant avec le
/// nom de la struct) plutôt que raccourcis : permet de corriger tous les
/// sites d'appel à partir du seul nom de champ, sans ambiguïté possible avec
/// un autre champ `uid`/`busy`/`tx`/`rx` du reste d'`AppState`.
/// Résultats de chargements asynchrones lancés depuis un thread de fond
/// (import glTF, chargement de scène) — regroupés hors de `AppState`
/// (roadmap post-audit 2026-08-29, vague 2.3, lot 4) : confinés aux mêmes 3
/// fichiers (`app/mod.rs`, `app/persistence.rs`, `app/demos.rs`), déjà
/// signalés comme un même sous-domaine par les commentaires de section
/// `--- import glTF asynchrone ---` / `--- chargement de scène asynchrone
/// (Load) ---` qui les précédaient dans `AppState`.
/// État de simulation par joueur réseau (positions pilotées, vie, frags,
/// classe, cooldowns...) — regroupé hors de `AppState` (roadmap post-audit
/// 2026-08-29, vague 2.3, lot 5) : le plus gros cluster restant, cœur de la
/// simulation multijoueur autoritaire côté serveur (cf. `multiplayer.rs`,
/// `health.rs`). Noms de champs conservés à l'identique (préfixe
/// `network_`/domaine déjà explicite) pour garder le correctif mécanique des
/// sites d'appel simple.
/// Projectiles simulés (boules de feu du joueur, attaques à distance des
/// créatures) — regroupés hors de `AppState` (roadmap post-audit
/// 2026-08-29, vague 2.3, lot 6) : même patron pour les deux familles
/// (liste simulée + pool d'affichage + version reçue du réseau côté client
/// connecté). Noms de champs conservés à l'identique.
/// État d'interpolation de la simulation à pas fixe (accumulateur de temps
/// réel + poses avant/après/rendues) — regroupé hors de `AppState` (roadmap
/// post-audit 2026-08-29, vague 2.3, lot 7) : les 4 champs ne servent qu'au
/// mélange visuel entre deux pas de simulation (`advance_play`,
/// `blend_render_poses`, `restore_sim_poses`), toujours lus/écrits ensemble.
/// Objets touchés par les entrées tactiles cette frame (tap net, presse
/// maintenue, début/fin de presse) — regroupés hors de `AppState` (roadmap
/// post-audit 2026-08-29, vague 2.3, lot 8) : les 4 champs sont lus
/// ensemble par le picking et exposés aux scripts Lua via `obj.tapped`/
/// `obj.touching`/`obj.touch_started`/`obj.touch_ended`.
/// Mécanique de glissé souris/gizmo (drag translate/rotate/scale, pan forcé,
/// état d'origine à restaurer si le glissé est annulé) — regroupée hors de
/// `AppState` (roadmap post-audit 2026-08-29, vague 2.3, lot 9) : confinée à
/// `app/picking.rs` (17 tests) et `app/selection.rs`, jamais lue par
/// `editor::build_ui` directement (contrairement à `gizmo_mode`/
/// `active_axis`/`selected_light`, laissés en place au niveau d'AppState
/// car ce sont eux que l'UI lit pour l'état visuel du gizmo).
/// Mesure de performance par frame (viewport courant, horodatage de la
/// dernière frame, FPS lissé, fenêtre de bilan périodique) — regroupée hors
/// de `AppState` (roadmap post-audit 2026-08-29, vague 2.3, lot 10) :
/// purement diagnostique, aucune de ces valeurs ne pilote de logique de jeu.
/// Historique d'édition de la scène (presse-papiers copier/coller, piles
/// annuler/refaire) — regroupé hors de `AppState` (roadmap post-audit
/// 2026-08-29, vague 2.3, lot 11) : confiné à `app/mod.rs`/`app/selection.rs`.
/// Génération asynchrone par IA (script d'un objet, scène entière) —
/// regroupée hors de `AppState` (roadmap post-audit 2026-08-29, vague 2.3,
/// lot 12) : même patron de canal `Sender`/`Receiver` de thread de fond que
/// `AsyncLoadState`/`FirebaseAuthState`.
/// Interpréteur Lua et ses caches — regroupés hors de `AppState` (roadmap
/// post-audit 2026-08-29, vague 2.3, lot 13) : deux variantes mutuellement
/// exclusives selon la cible (`mlua` natif vs `rilua` sur wasm32, cf.
/// Cargo.toml — `lua-src` ne sait pas construire Lua pour
/// `wasm32-unknown-unknown`, Sprint 114), gardées `#[cfg]` à l'identique de
/// leur emplacement d'origine dans `AppState`.
pub struct ScriptingState {
    #[cfg(not(target_arch = "wasm32"))]
    lua: Lua,
    /// Breakpoints Lua basiques (Sprint 128) — cf. `scripting::LuaBreakpoints`.
    #[cfg(not(target_arch = "wasm32"))]
    lua_breakpoints: scripting::LuaBreakpoints,
    /// Chunks Lua déjà compilés, indexés par hash de la source (évite de re-parser
    /// le même script à chaque frame).
    #[cfg(not(target_arch = "wasm32"))]
    script_cache: HashMap<u64, mlua::Function>,
    /// Backend Lua du player web (Sprint 137) — symétrique de `lua`/`script_cache`
    /// ci-dessus, sur `rilua` au lieu de `mlua` (cf. `scripting_web`). Pas de
    /// breakpoints ici : fonctionnalité éditeur, absente du player web.
    #[cfg(target_arch = "wasm32")]
    lua_web: rilua::Lua,
    #[cfg(target_arch = "wasm32")]
    script_cache_web: HashMap<u64, rilua::Function>,
}

/// Ce que Play écrase et que Stop doit rendre (roadmap post-audit UX v2
/// 2026-09-04, 3.4) : le point de vue d'édition (la caméra de jeu ou de suivi
/// prend le relais en Play), la sélection (vidée en Play pour ne pas laisser
/// un gizmo en concurrence avec la physique), la caméra libre, et le drapeau
/// « modifié » (les widgets qui bougent en Play changent l'empreinte UI et le
/// posaient à tort — cf. `scene_settings_fingerprint`).
pub(crate) struct EditContext {
    pub(crate) camera_target: Vec3,
    pub(crate) camera_distance: f32,
    pub(crate) camera_yaw: f32,
    pub(crate) camera_pitch: f32,
    pub(crate) selection: Option<usize>,
    pub(crate) selected: Vec<usize>,
    pub(crate) selected_light: Option<usize>,
    pub(crate) fly_cam: bool,
    pub(crate) scene_dirty: bool,
    /// Empreinte des réglages de scène hors objets à l'entrée en Play : s'ils
    /// ont changé pendant la partie (lumière, HUD… édités en pause), la scène
    /// reste marquée modifiée au Stop — seuls les objets sont restaurés.
    pub(crate) settings_fingerprint: String,
}

pub struct AiGenState {
    ai_tx: Sender<(usize, Result<String, String>)>,
    ai_rx: Receiver<(usize, Result<String, String>)>,
    /// Une génération IA est en cours (désactive le bouton, affiche l'état).
    pub ai_busy: bool,
    ai_scene_tx: Sender<Result<Scene, String>>,
    ai_scene_rx: Receiver<Result<Scene, String>>,
    /// Mode de la génération de scène en cours : `true` = remplacer, `false` = ajouter.
    ai_scene_replace: bool,
}

pub struct EditHistoryState {
    /// Presse-papiers d'objets (copier/coller).
    clipboard: Vec<SceneObject>,
    undo_stack: VecDeque<SceneSnapshot>,
    redo_stack: Vec<SceneSnapshot>,
}

pub struct PerfState {
    viewport: (f32, f32),
    last_frame: Instant,
    /// Images par seconde lissées (moyenne mobile exponentielle), pour le bandeau d'état.
    fps: f32,
    /// Fenêtre du bilan de perf périodique (cf. `log_perf_window` dans
    /// `simulation.rs`) : début de la fenêtre courante et pire `dt` observé dedans.
    perf_window_start: Instant,
    perf_window_worst_dt: f32,
    /// Pire durée d'`advance_play` (simulation seule) sur la fenêtre courante —
    /// pas forcément la même frame que `perf_window_worst_dt`, c'est un
    /// indicateur de *quel côté* (sim vs rendu/présentation) chercher un à-coup.
    perf_window_worst_sim: f32,
    /// Durée des scripts et de la physique du dernier pas fixe (ms), et dernier
    /// journal « pas lent » — diagnostic des saccades (cf. `sim_step`). La
    /// physique couvre pilotage des joueurs et de l'IA, corps scriptés et pas
    /// rapier (pas seulement ce dernier, depuis le 24 septembre 2026).
    sim_scripts_ms: f32,
    sim_physics_ms: f32,
    last_slow_step_log: Option<Instant>,
}

pub struct DragState {
    dragging: bool,
    /// Pan forcé en cours (clic milieu / Maj+glisser) : déplace la caméra quel
    /// que soit l'outil actif, sans passer par le gizmo ni la sélection.
    pan_dragging: bool,
    last_cursor: Option<(f64, f64)>,
    press_cursor: Option<(f64, f64)>,
    drag_start_t: f32,
    drag_start_angle: f32,
    drag_orig_pos: Vec3,
    drag_orig_rot: Quat,
    drag_orig_scale: Vec3,
    /// Positions d'origine de tous les objets sélectionnés (gizmo translate multi).
    drag_orig_positions: Vec<(usize, Vec3)>,
    /// Transforms d'origine de la sélection (gizmo rotate/scale multi, autour d'un pivot).
    drag_orig_transforms: Vec<(usize, Transform)>,
    /// Pivot commun (centroïde de la sélection) pour rotate/scale multi.
    drag_pivot: Vec3,
    /// Le prochain clic ajoute/retire de la sélection (Cmd/Maj enfoncé).
    additive: bool,
    /// Lumière en cours de déplacement au gizmo (avec `active_axis`).
    drag_light: Option<usize>,
    /// Une poignée de gizmo vient d'être saisie mais rien n'a encore bougé :
    /// l'entrée d'undo n'est poussée qu'au premier vrai déplacement (roadmap
    /// post-audit UX v2 2026-09-04, 3.5 — avant, un simple clic sur une poignée
    /// marquait la scène modifiée et ajoutait une entrée d'undo vide).
    undo_pending: bool,
}

pub struct TouchState {
    /// Objet « tactile » touché cette frame (exposé une frame à son script via `obj.tapped`).
    tapped_obj: Option<usize>,
    /// Objet sous presse actuellement maintenue (du PointerDown au PointerUp) —
    /// pour `obj.touching` côté script. Contrairement à `tapped_obj` (vrai une
    /// seule frame au relâché, seulement pour un tap net sans glissé), reste
    /// `Some` sur toute la durée de la presse, quelle que soit la position
    /// courante du curseur.
    touched_obj: Option<usize>,
    /// Une seule frame : l'objet vient de recevoir la presse qui commence
    /// (`obj.touch_started`).
    touch_started_obj: Option<usize>,
    /// Une seule frame : la presse démarrée sur cet objet vient de se terminer
    /// (`obj.touch_ended`), qu'elle se relâche dessus ou après un glissé.
    touch_ended_obj: Option<usize>,
}

pub struct SimPosesState {
    /// Accumulateur de temps réel pour la simulation à **pas fixe** (découplée du rendu).
    sim_accumulator: f32,
    /// Poses (position, rotation, échelle) de tous les objets après l'**avant-dernier**
    /// pas de simulation à pas fixe. Couplé à `sim_curr_poses` pour l'interpolation de
    /// rendu (cf. `advance_play`) : le rendu affiche un mélange des deux pondéré par
    /// l'accumulateur, au lieu de la dernière pose brute — sans quoi une frame affiche
    /// tantôt 0, tantôt 2 pas de simulation selon l'alignement rendu/60 Hz, un
    /// à-coup visible en continu (« judder »).
    sim_prev_poses: Vec<(Vec3, Quat, Vec3)>,
    /// Poses après le **dernier** pas de simulation — l'état « vrai » de la simulation,
    /// restauré avant chaque nouveau pas (cf. `restore_sim_poses` : les transforms
    /// affichés peuvent s'en écarter d'une fraction de pas à cause du mélange visuel).
    sim_curr_poses: Vec<(Vec3, Quat, Vec3)>,
    /// Poses telles qu'écrites par le **dernier** `blend_render_poses` : référence de
    /// `restore_sim_poses` pour distinguer « transform encore égal au mélange » (à
    /// restaurer) d'une écriture externe survenue depuis (à respecter). Vide = pas de
    /// mélange valide (début de Play, scène modifiée).
    sim_render_poses: Vec<(Vec3, Quat, Vec3)>,
}

pub struct ProjectilesState {
    /// Boules de feu en vol (cf. `fireball.rs`) : simulées ici en solo **et** sur
    /// le serveur autoritaire (joueurs réseau) — un client connecté n'en simule
    /// aucune, il affiche celles du `Snapshot` (cf. `net_projectiles`).
    fireballs: Vec<fireball::Fireball>,
    /// Temps de recharge (s) restant par **objet tireur** (indice dans
    /// `scene.objects`) : la même table sert au joueur local (solo) et aux joueurs
    /// réseau (serveur) — validation côté simulation, un client qui spamme
    /// `fire: true` ne tire pas plus vite pour autant.
    fireball_cooldowns: HashMap<usize, f32>,
    /// Pool d'objets de scène (sphères émissives) réutilisés pour afficher les
    /// boules de feu — créés à la demande, masqués quand inutilisés, jamais
    /// retirés en cours de partie (retirer décalerait tous les indices).
    fireball_pool: Vec<usize>,
    /// Projectiles (position + arme) reçus du dernier `Snapshot` serveur (client
    /// connecté uniquement) : affichés tels quels via le pool.
    net_projectiles: Vec<(Vec3, usize)>,
    /// États des attaques à distance des créatures PNJ (pistolet à eau de la
    /// n°3, feu de la n°8, étincelle de la n°9, spore de la n°10) — un état
    /// par entrée de `creature_attack::RANGED_CREATURE_ATTACKS`, même indice.
    creature_ranged: Vec<creature_attack::RangedState>,
    /// Projectiles de créatures en vol (cf. `creature_attack::CreatureShot`).
    creature_shots: Vec<creature_attack::CreatureShot>,
    /// Pool d'affichage des projectiles de créatures, même principe que
    /// `fireball_pool`.
    creature_shot_pool: Vec<usize>,
    /// Projectiles de créature (position, direction, config) reçus du dernier
    /// `Snapshot` serveur (client connecté uniquement) — même principe que
    /// `net_projectiles`, affichés tels quels via le pool.
    net_creature_shots: Vec<(Vec3, Vec3, usize)>,
}

/// Connexion réseau côté client (roadmap post-audit 2026-09-03, 3.3) : transport,
/// identité serveur, statut affiché et état local prédit/reçu — distinct de
/// `NetworkPlayersState`, qui suit les **autres** joueurs (positions, vie, frags),
/// pas la connexion elle-même ni le joueur local.
pub struct NetConnectionState {
    /// Évènements de gameplay produits par la simulation (ex. monstre vaincu par
    /// une boule de feu) à diffuser aux clients — drainés par le serveur headless
    /// à chaque tick (cf. `take_net_events`). Reste vide hors serveur (le joueur
    /// solo entend ses sons directement, il n'a personne à prévenir).
    pending_net_events: Vec<crate::net::protocol::GameEvent>,
    /// Connexion au serveur multijoueur (cf. `network_client.rs`), si ce client
    /// a rejoint une partie en ligne. Desktop + Android seulement : `net::client`
    /// dépend de `tokio`, pas encore ciblé sur iOS (cf. `net/mod.rs`).
    #[cfg(not(target_os = "ios"))]
    net_client: Option<crate::net::client::NetClient>,
    /// Identifiant attribué par le serveur à ce client (`ServerMsg::Welcome`),
    /// une fois connecté. Sert à repérer sa propre entité dans les `Snapshot`
    /// reçus (cf. `net_local_interp` : le serveur reste maître même de la
    /// position du joueur local, `network_client::poll_network` se contente
    /// d'afficher ce qu'il reçoit).
    net_player_id: Option<crate::net::protocol::PlayerId>,
    /// Message de statut réseau à afficher dans l'UI (connecté/déconnecté/erreur).
    pub net_status: String,
    /// Autres joueurs réseau visibles par ce client, affichés comme des
    /// « fantômes » (objet de scène dont la position suit le dernier `Snapshot`
    /// reçu, interpolée — cf. `net::interpolation::RemoteEntity`), pas simulés
    /// localement (le serveur est autoritaire sur eux).
    remote_players: HashMap<crate::net::protocol::PlayerId, network_client::RemotePlayer>,
    /// Indices dans `scene.objects` de fantômes de joueurs réseau abandonnés
    /// (joueur parti — `PlayerLeft` — ou session réinitialisée) : recyclés par
    /// `ensure_remote_player` pour le prochain joueur plutôt que de laisser
    /// `scene.objects` grossir sans limite à chaque va-et-vient de connexion
    /// sur un salon partagé qui tourne pendant des heures (chaque reconnexion
    /// obtient un nouveau `PlayerId`, donc sans recyclage l'ancien fantôme
    /// restait à jamais dans `scene.objects`, invisible mais toujours présent
    /// — coût de simulation/rendu proportionnel à `scene.objects.len()`).
    ghost_free_list: Vec<usize>,
    /// `true` si un fantôme réseau (joueur distant ou créature diffusée par le
    /// serveur) a changé de visibilité depuis le dernier appel à
    /// `network_client::poll_network` — un fantôme masqué n'a pas de corps
    /// physique (cf. `runtime::physics::Physics::build`), donc chaque
    /// bascule doit reconstruire le monde physique pour que son collider
    /// apparaisse/disparaisse (même mécanisme que `App::update_waves` pour
    /// une manche révélée). Remis à `false` une fois le rebuild fait.
    net_visibility_dirty: bool,
    /// Horodatage du dernier `Snapshot` reçu couvrant chaque créature autoritaire
    /// (indexée par `SceneObject`, cf. `network_client::handle_server_msg`). Sert
    /// de filet de secours (`simulation::advance_play`) : si le serveur ne
    /// diffuse jamais (room jointe sans succès, scène désynchronisée) ou cesse
    /// de diffuser une créature donnée, on reprend sa simulation locale plutôt
    /// que de la laisser figée pour toujours — cf. `[[creature-freeze-...]]`.
    net_creature_last_snapshot: HashMap<usize, Instant>,
    /// Historique (2 derniers points) de la position du joueur **local** telle
    /// que rapportée par le serveur — même mécanisme d'interpolation que les
    /// fantômes des autres joueurs (`RemoteEntity`). Sert de référence
    /// autoritative pour la réconciliation (`apply_local_network_position`) :
    /// le joueur local reste piloté par prédiction immédiate (`sim_step`), le
    /// serveur ne corrige que si l'écart dépasse `interpolation::SNAP_THRESHOLD`.
    #[cfg(not(target_os = "ios"))]
    net_local_interp: crate::net::interpolation::RemoteEntity,
    /// Dernière vie connue du joueur local (0..1, cf. `app::health`,
    /// GAMEDESIGN_EN_LIGNE.md §3.1/§3.4) : lue telle quelle du dernier
    /// `Snapshot` reçu pour notre propre `PlayerId` — même principe que
    /// `RemotePlayer::health` pour les autres joueurs. `None` hors ligne ou
    /// avant le premier snapshot.
    #[cfg(not(target_os = "ios"))]
    net_local_health: Option<f32>,
    /// Frags individualisés connus du joueur local (brique de progression pour
    /// un futur MMORPG) — même principe que `net_local_health` : lu tel quel
    /// du dernier `Snapshot`. `None` hors ligne ou avant le premier snapshot.
    #[cfg(not(target_os = "ios"))]
    net_local_kills: Option<u32>,
    /// Assists individualisés connus du joueur local (Phase L Sprint 3,
    /// `sprint2audijeu0718.md`, GDD §8.3) — même principe que `net_local_kills`.
    #[cfg(not(target_os = "ios"))]
    net_local_assists: Option<u32>,
    /// Historique court (~1 s) des positions **prédites** du joueur local, une par
    /// frame (cf. `apply_local_network_position`). La position renvoyée par le
    /// serveur est en retard d'une latence aller-retour + un tick : la comparer à la
    /// position prédite *instantanée* la déclare « désynchronisée » dès qu'on bouge
    /// (écart ≈ vitesse × latence ≈ 1 m au-delà de `SNAP_THRESHOLD` à 4,5 m/s sur le
    /// VPS réel) — d'où une correction continue qui freinait et faisait trembler le
    /// personnage en pleine course. La position
    /// serveur est donc validée contre la **trajectoire récente** : si elle est
    /// proche d'un point où l'on est réellement passé, on est en phase (le serveur
    /// est juste en retard), pas de correction.
    #[cfg(not(target_os = "ios"))]
    net_local_history: std::collections::VecDeque<(crate::time_compat::Instant, Vec3)>,
    /// Horodatage du dernier `ClientMsg::Input` envoyé au serveur : `poll_network`
    /// est appelée une fois par frame de rendu, potentiellement bien au-dessus du
    /// tick serveur — ce champ sert à plafonner le débit d'envoi à
    /// `network_client::INPUT_SEND_INTERVAL` plutôt que d'envoyer un message par
    /// frame affichée.
    #[cfg(not(target_os = "ios"))]
    net_last_input_sent: Option<crate::time_compat::Instant>,
    /// Horodatage du dernier `ServerMsg` reçu, **quel qu'il soit** (`Welcome`,
    /// `Snapshot`, évènement… — tout message prouve que le serveur est vivant).
    /// Watchdog applicatif (`network_client::NET_SILENCE_TIMEOUT`) : le
    /// transport peut être à moitié mort (TCP half-open, façade Caddy qui gèle)
    /// sans que `NetClient::is_alive()` ne bascule — un silence prolongé est
    /// alors le seul symptôme. Armé dès la connexion (pas seulement au premier
    /// message), pour couvrir aussi un serveur qui accepte la socket mais ne
    /// répond jamais.
    #[cfg(not(target_os = "ios"))]
    net_last_server_msg: Option<crate::time_compat::Instant>,
    /// Paramètres `(url, nom, salon)` de la dernière connexion **lancée** —
    /// ce que la reconnexion automatique rejoue à l'identique après une
    /// coupure (cf. `network_client::poll_network`). `None` tant qu'on ne
    /// s'est jamais connecté, remis à `None` par une déconnexion
    /// **volontaire** (`disconnect_from_server`) — quitter la partie ne doit
    /// jamais déclencher une reconnexion dans le dos du joueur — et par
    /// l'échec de la poignée de main initiale ou un `JoinRejected`
    /// (`network_client::fail_connection`, roadmap post-audit UX v2
    /// 2026-09-04, 2.1/2.3) : un serveur injoignable ou qui refuse n'est pas
    /// une coupure à réparer.
    /// Quatrième champ (Sprint 3, `sprint10audit.md`) : la classe choisie
    /// (`multiplayer::PlayerClass::to_u8`) au `Join` initial — rejouée à
    /// l'identique par la reconnexion automatique, comme le reste du tuple.
    /// Cinquième champ (Sprint 21, `sprintreflecion.md`) : le mode de manche
    /// choisi (`multiplayer::RoundObjective::to_u8`), même principe.
    #[cfg(not(target_os = "ios"))]
    net_last_connect: Option<(String, String, String, u8, u8)>,
    /// Reconnexion automatique en cours, s'il y en a une (cf.
    /// `network_client::ReconnectState` : numéro de tentative, prochain essai,
    /// tentative de fond éventuellement en vol). `None` = connexion saine ou
    /// définitivement abandonnée.
    #[cfg(not(target_os = "ios"))]
    net_reconnect: Option<network_client::ReconnectState>,
    /// Début de la poignée de main du `net_client` courant (roadmap post-audit
    /// UX v2 2026-09-04, 2.1) : `poll_network` abandonne une connexion encore
    /// `Handshake::Pending` au-delà de `net::client::CONNECT_TIMEOUT` — seul
    /// filet sur le web (le navigateur n'a pas de délai réglable), ceinture
    /// et bretelles en natif (le thread réseau a le sien). `None` hors
    /// connexion ou une fois la socket ouverte.
    #[cfg(not(target_os = "ios"))]
    net_connect_started: Option<crate::time_compat::Instant>,
    /// Origine de l'horloge monotone des sondes `ClientMsg::Ping` (2.6) :
    /// `t` = millisecondes écoulées depuis cet instant, opaque pour le serveur.
    #[cfg(not(target_os = "ios"))]
    net_ping_epoch: crate::time_compat::Instant,
    /// Dernier `Ping` envoyé (cadence `network_client::PING_INTERVAL`) —
    /// `None` = le prochain part tout de suite (premier après le `Welcome`).
    #[cfg(not(target_os = "ios"))]
    net_last_ping_sent: Option<crate::time_compat::Instant>,
    /// Aller-retour lissé (ms, cf. `network_client::smooth_rtt`), `None`
    /// tant qu'aucun `Pong` n'est revenu — affiché dans la pastille réseau
    /// (« 48 ms »), `net_stats` et l'état du pont pilote (`net_rtt_ms`).
    #[cfg(not(target_os = "ios"))]
    net_rtt_ms: Option<f32>,
}

/// Attaque de corps-à-corps du joueur local (roadmap post-audit 2026-09-03, 3.3,
/// lot 15/N) : cooldown, missile en vol, préparation, reculs encaissés — état de
/// combat *local* uniquement, distinct de `NetworkPlayersState` (cooldowns/vie des
/// AUTRES joueurs réseau).
pub struct PlayerAttackState {
    /// Temps restant (s) avant la prochaine attaque possible (cf. `Controller::attack_cooldown`).
    /// Sans ce temporisateur, maintenir le bouton défait instantanément tout ce qui entre
    /// en portée, sans le moindre risque — verrouillé par un test dédié.
    attack_cooldown_remaining: f32,
    /// Missile d'attaque en vol (cf. `Scene::attack_at` → tir à distance) : `None` = pas
    /// de tir en cours. L'impact réel (mise à mort) n'est résolu qu'à l'arrivée, pas au
    /// moment du tir — laisse le temps à la cible de continuer d'approcher, donc de
    /// mordre avant que le coup ne porte (le vrai risque qu'une résolution instantanée
    /// ne pouvait pas garantir, cf. audit_sprint.md).
    attack_projectile: Option<AttackProjectile>,
    /// Préparation d'attaque en cours (cf. `Controller::attack_windup`) : `None` = pas de
    /// tir en préparation. La cible est verrouillée dès l'appui, mais le missile ne part
    /// qu'une fois le temps de préparation écoulé — le joueur reste exposé pendant ce
    /// temps (aucune invulnérabilité), créant enfin un vrai risque en 1 contre 1 (cf.
    /// audit_sprint.md : le temps de vol du missile seul ne suffisait pas).
    attack_charge: Option<AttackCharge>,
    /// Reculs (knockback) en cours : (indice d'objet, vitesse horizontale, temps restant
    /// en s) — cf. `KNOCKBACK_SPEED`/`KNOCKBACK_DURATION`. Prioritaire sur le pilotage
    /// IA tant que le temps n'est pas écoulé (sinon la poursuite écraserait le recul dès
    /// la frame suivante).
    stagger: Vec<(usize, Vec3, f32)>,
    /// Temps restant (s) avant la prochaine ruée possible (14 septembre 2026,
    /// capacité 4) — cf. `combat::update_dash`. Même motif que
    /// `attack_cooldown_remaining` : décompté chaque frame, pas seulement au
    /// relâchement de la touche.
    dash_cooldown_remaining: f32,
    /// Temps restant (s) du glissement de roulade en cours (14 septembre
    /// 2026) — `> 0` : `combat::update_dash` avance la position de
    /// `roll_velocity * dt` chaque tick au lieu de lire la touche, et
    /// `simulation::apply_ability_animations` affiche le clip `Dash`
    /// pendant ce temps (décompté uniquement par `update_dash`, pas par
    /// `apply_ability_animations` — une seule source de vérité pour éviter
    /// de consommer le minuteur deux fois plus vite).
    roll_anim_remaining: f32,
    /// Vitesse (m/s, monde) du glissement en cours — constante sur toute la
    /// roulade, calculée une fois au déclenchement (`multiplayer::
    /// DASH_DISTANCE` divisé par `ROLL_ANIM_SECONDS`, direction regardée par
    /// le joueur) pour parcourir exactement la distance prévue en une durée
    /// fixe : un vrai glissage au sol, pas un bond instantané suivi d'une
    /// culbute figée sur place.
    roll_velocity: Vec3,
    /// Temps restant (s) d'affichage du clip `Attack` après un **appui** sur
    /// une touche d'attaque (14 septembre 2026 au soir, correctif « J/1/G ne
    /// font rien » sur le site déployé) : sans cible à portée, `update_attack`
    /// ne pose ni `attack_charge` ni `attack_projectile`, et le clip ne
    /// durait que le temps de l'appui — une pression brève (~100 ms) ne
    /// montrait que quelques images, indiscernable d'une touche morte. Armé
    /// sur le front montant de `input_state.attack`, décompté par
    /// `simulation::apply_ability_animations` (seul lecteur/écrivain).
    swing_anim_remaining: f32,
    /// Idem pour le clip `Cast` (tir K/3 et soin H) — cf. `swing_anim_remaining`.
    cast_anim_remaining: f32,
    /// État de la touche d'attaque au tick précédent (détection du front
    /// montant pour `swing_anim_remaining`).
    attack_was_down: bool,
    /// Idem pour tir/soin (`cast_anim_remaining`).
    cast_was_down: bool,
}

pub struct NetworkPlayersState {
    /// Joueurs réseau connectés (cf. `multiplayer.rs`) : indice de
    /// l'objet de scène que chacun pilote, dans `scene.objects`.
    network_players: HashMap<crate::net::protocol::PlayerId, usize>,
    /// Dernier `Input` reçu de chaque joueur réseau (remplacé, pas cumulé : le
    /// client renvoie son état complet à chaque message).
    network_inputs: HashMap<crate::net::protocol::PlayerId, multiplayer::NetworkInput>,
    /// Temps de recharge (s) restant avant la prochaine attaque possible de
    /// chaque joueur réseau (cf. `multiplayer::update_network_attacks`).
    network_attack_cooldowns: HashMap<crate::net::protocol::PlayerId, f32>,
    /// Vie individualisée de chaque joueur réseau (0..1, cf. `app::health`,
    /// GAMEDESIGN_EN_LIGNE.md §3.1) : remplace le champ scalaire unique
    /// (`hud_health`, pensé pour un seul joueur local) côté multijoueur — un
    /// joueur peut désormais mourir sans que la manche entière échoue pour tous.
    network_health: HashMap<crate::net::protocol::PlayerId, f32>,
    /// Frags individualisés par joueur réseau (cf. `app::health`) : nombre de
    /// monstres vaincus par **ce** joueur depuis sa connexion, toutes méthodes
    /// confondues (attaque au contact, boule de feu) — brique de progression
    /// pour un futur MMORPG (contribution individuelle, pas un score de salon
    /// partagé). Diffusé à tous via `EntityDelta::kills`, pas seulement au
    /// joueur concerné.
    network_kills: HashMap<crate::net::protocol::PlayerId, u32>,
    /// Assists individualisés par joueur réseau (GDD §8.3) : nombre de fois où
    /// **ce** joueur a porté un dégât à un monstre achevé par un autre joueur
    /// peu après (cf. `multiplayer::credit_assists_on_kill`) — distinct de
    /// `network_kills`, jamais incrémentés pour la même mise à mort (le
    /// tireur reçoit le frag, les autres contributeurs l'assist).
    network_assists: HashMap<crate::net::protocol::PlayerId, u32>,
    /// Dernier instant (`self.time`) où chaque joueur réseau a porté un dégât
    /// à chaque monstre encore vivant (indice d'objet → joueur → instant) —
    /// mémoire courte servant uniquement à décider qui a droit à un assist
    /// quand ce monstre meurt (cf. `multiplayer::ASSIST_WINDOW`), purgée à
    /// chaque mise à mort résolue (`credit_assists_on_kill`) pour ne jamais
    /// compter sur la vie suivante du même emplacement après respawn.
    damage_contributions: HashMap<usize, HashMap<crate::net::protocol::PlayerId, f32>>,
    /// Classe choisie par chaque joueur réseau au `Join` (cf.
    /// `multiplayer::PlayerClass`, GAMEDESIGN_MMORPG.md §3.2) — appliquée une
    /// fois pour toutes au spawn (vitesse, PV max), relue pour les
    /// modificateurs qui dépendent du tick courant (dégâts, soin, réanimation).
    network_classes: HashMap<crate::net::protocol::PlayerId, multiplayer::PlayerClass>,
    /// PV max de chaque joueur réseau (base `health::MAX_HEALTH` modulée par
    /// sa classe, ex. Éclaireur ×0,70) — remplace la constante plate partout
    /// où la vie est clampée ou testée à pleine vie (cf. `health::max_health_for`).
    network_max_health: HashMap<crate::net::protocol::PlayerId, f32>,
    /// Grâce d'apparition restante (s) par joueur réseau : pas de dégâts de
    /// contact tant qu'elle court (roadmap post-audit UX v2 2026-09-04, 0.1
    /// bis — les monstres du hameau sont au contact du point d'apparition et
    /// tuaient tout arrivant en ~6 s, d'où la « Manche perdue » immédiate).
    network_spawn_grace: HashMap<crate::net::protocol::PlayerId, f32>,
    /// Réanimation en cours (GDD §8.1, exclusivité Soutien) : pour chaque
    /// **soigneur**, la cible spectatrice qu'il canalise et le temps déjà
    /// accumulé (s) — remis à zéro si la cible change ou si le canal
    /// s'interrompt (cf. `health::update_network_revive`).
    network_revive: HashMap<crate::net::protocol::PlayerId, (crate::net::protocol::PlayerId, f32)>,
    /// Cooldown restant (s) par paire (indice de créature mordeuse, joueur réseau)
    /// — cf. `health::update_creature_bite`. Clé composite plutôt qu'un cooldown
    /// par créature seule : deux joueurs au contact de la même créature ne
    /// doivent pas partager un seul temporisateur (l'un mordu ne doit pas
    /// « protéger » l'autre).
    bite_cooldowns: HashMap<(usize, crate::net::protocol::PlayerId), f32>,
    /// Dernières sources de dégâts subies par chaque joueur réseau — type
    /// d'agresseur et indice de l'objet attaquant — bornées à
    /// `health::DEATH_CAUSE_WINDOW` (Sprint 2, `sprint10audit.md`) :
    /// consommées à la mort pour calculer `net::protocol::DeathCause`
    /// (diagnostic de mort, GDD §16.5), purgées ensuite (`health::
    /// compute_death_cause`).
    recent_damage: HashMap<
        crate::net::protocol::PlayerId,
        VecDeque<(crate::net::protocol::DeathCauseKind, usize)>,
    >,
    /// Cooldown restant (s) de la ruée par joueur réseau (14 septembre 2026,
    /// capacité 4 — kit 1-2-3-4) : évite un joueur réseau qui maintiendrait la
    /// touche de ruée en continu, symétrique du cooldown d'attaque
    /// (`network_attack_cooldowns`, non montré ici mais même motif).
    network_dash_cooldowns: HashMap<crate::net::protocol::PlayerId, f32>,
    /// Minuteurs d'animation des capacités par joueur réseau (14 septembre
    /// 2026 au soir) : côté serveur, le clip Attack/Cast/Block/Dash de chaque
    /// joueur est élu d'après son `Input` et part dans `EntityDelta::anim_clip`
    /// — sans quoi les **autres** joueurs ne voyaient jamais un coup ou un sort
    /// (seul Walk/Idle était diffusé), cf. `multiplayer::update_network_ability_animations`.
    network_ability_anims: HashMap<crate::net::protocol::PlayerId, multiplayer::NetAbilityAnim>,
    /// Réapparition PvP (14 septembre 2026 au soir, `Scene::ability_bar`) :
    /// temps restant (s) avant qu'un joueur réseau vaincu réapparaisse au point
    /// de départ (cf. `health::update_network_respawn`) — sans elle, un joueur
    /// tué en duel restait à terre jusqu'à une réanimation de Soutien.
    network_respawn_timers: HashMap<crate::net::protocol::PlayerId, f32>,
}

pub struct AsyncLoadState {
    import_tx: Sender<ImportResult>,
    import_rx: Receiver<ImportResult>,
    /// Scène chargée en thread de fond, avec le chemin dont elle vient (il
    /// devient la cible de « Enregistrer », cf. `AppState::scene_file`).
    scene_load_tx: Sender<Result<(String, Scene), String>>,
    scene_load_rx: Receiver<Result<(String, Scene), String>>,
    /// Vrai après remplacement de la scène : le renderer doit reconstruire les meshes GPU importés.
    imported_dirty: bool,
    /// Ouverture de projet en thread de fond (roadmap post-audit UX v2
    /// 2026-09-04, 6.1), cf. `AppState::open_project_async`.
    project_tx: Sender<ProjectOpenResult>,
    project_rx: Receiver<ProjectOpenResult>,
    /// Résultat d'ouverture à remonter à l'éditeur (récents, modale d'erreur)
    /// — cf. `AppState::take_project_open_outcome`.
    project_outcome: Option<Result<usize, (std::path::PathBuf, String)>>,
    /// Duplication de projet en thread de fond (roadmap 6.1), cf.
    /// `AppState::duplicate_project_async`.
    duplicate_tx: Sender<Result<std::path::PathBuf, String>>,
    duplicate_rx: Receiver<Result<std::path::PathBuf, String>>,
    /// Tâche bloquante en cours (« Ouverture de X… », « Duplication de X… »)
    /// pour la barre d'état, `None` au repos.
    busy: Option<String>,
    /// Noms des fichiers glTF en cours d'import (« Import de X… », roadmap 6.2).
    importing: Vec<String>,
}

pub struct FirebaseAuthState {
    /// `uid` Firebase du joueur local une fois connecté (`sign_in`/`sign_up`,
    /// cf. `network_client`) : transmis au `Join` pour que le serveur puisse
    /// créditer la progression au bon compte. `None` = partie anonyme, sans
    /// compte.
    firebase_uid: Option<String>,
    /// Une requête Firebase (sign in/up) est en cours (évite d'en empiler
    /// plusieurs si l'utilisateur clique deux fois).
    firebase_busy: bool,
    /// Canal de résultat des requêtes Firebase (thread de fond, cf. les
    /// requêtes IA existantes) : `Ok((uid, id_token))` ou message d'erreur.
    /// Types universels (`String`) : pas besoin de gater ces champs par
    /// plateforme, seules les fonctions qui les produisent
    /// (`net::firebase::sign_in`/`sign_up`) le sont.
    firebase_tx: std::sync::mpsc::Sender<FirebaseAuthResult>,
    firebase_rx: std::sync::mpsc::Receiver<FirebaseAuthResult>,
    /// Jeton d'authentification Firebase (`?auth=...`), nécessaire pour poster
    /// un message de chat (écriture réservée aux comptes connectés). `None`
    /// tant qu'aucun `sign_in`/`sign_up` n'a réussi.
    firebase_id_token: Option<String>,
}

pub struct NetPanelsState {
    /// Derniers messages de chat connus (dernier `request_refresh_chat`
    /// réussi) ; `ChatLine` est une représentation universelle (pas
    /// `net::firebase::ChatMessage`, absent des cibles mobiles), cf.
    /// `network_client`.
    pub chat_messages: Vec<network_client::ChatLine>,
    /// Une requête de chat (envoi ou rafraîchissement) est en cours.
    chat_busy: bool,
    chat_tx: std::sync::mpsc::Sender<Result<Vec<network_client::ChatLine>, String>>,
    chat_rx: std::sync::mpsc::Receiver<Result<Vec<network_client::ChatLine>, String>>,
    /// Dernier classement connu (dernier `request_refresh_leaderboard` réussi).
    pub leaderboard: Vec<network_client::LeaderboardLine>,
    /// Une requête de classement est en cours.
    leaderboard_busy: bool,
    leaderboard_tx: std::sync::mpsc::Sender<Result<Vec<network_client::LeaderboardLine>, String>>,
    leaderboard_rx: std::sync::mpsc::Receiver<Result<Vec<network_client::LeaderboardLine>, String>>,
    /// Derniers `uid` en ligne connus (dernier `request_refresh_online_players`
    /// réussi, cf. `net::firebase::list_online_players` — Phase L Sprint 1,
    /// `sprint2audijeu0718.md`). Présence globale par compte Firebase, pas
    /// filtrée par salon : la RTDB ne garde pas trace du salon dans
    /// `presence/<uid>`, seulement le dernier heartbeat.
    pub online_players: Vec<String>,
    /// Une requête de présence (rafraîchissement ou heartbeat) est en cours.
    online_players_busy: bool,
    online_players_tx: std::sync::mpsc::Sender<Result<Vec<String>, String>>,
    online_players_rx: std::sync::mpsc::Receiver<Result<Vec<String>, String>>,
}

/// Raccourcis de fichier relayés du clavier (`lib.rs`) vers l'éditeur — cf.
/// `AppState::pending_shortcut`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorShortcut {
    /// Cmd+Maj+S : « Enregistrer sous… » (sélecteur de fichier).
    SaveAs,
    /// Cmd+O : « Ouvrir… » (scène ou manifeste de projet).
    Open,
    /// Cmd+N : assistant « Nouveau projet ».
    NewProject,
}

pub struct AppState {
    pub scene: Scene,
    /// Projet ouvert (Sprint 3, manifeste `project.rusteegear.json`), posé par
    /// `open_project`/`create_project`. `None` en mode « scène seule »
    /// (comportement historique, toujours supporté) — cf. `crate::project`.
    pub current_project: Option<crate::project::ProjectRoot>,
    /// Fichier auquel la scène courante est liée hors projet (roadmap
    /// post-audit UX v2 2026-09-04, 3.2) : posé par « Ouvrir… » et par
    /// « Enregistrer sous… », effacé par une scène neuve/une démo. Cible des
    /// Cmd+S suivants et du titre de la fenêtre. `None` = scène sans fichier :
    /// Cmd+S ouvre alors « Enregistrer sous… » au lieu d'écrire en silence
    /// dans `~/motor3derust_scene.json`.
    pub scene_file: Option<std::path::PathBuf>,
    /// Écran d'accueil de l'éditeur à ouvrir (roadmap post-audit UX v2
    /// 2026-09-04, 3.1) : posé par `lib::make_app` quand aucun projet n'est
    /// rouvert au démarrage, consommé par `gfx::renderer::frame`.
    pub editor_welcome_pending: bool,
    /// Contexte d'édition mis de côté à l'entrée en Play et restauré au Stop
    /// (roadmap post-audit UX v2 2026-09-04, 3.4) — cf. `EditContext`.
    pub(crate) edit_context: Option<EditContext>,
    /// Confirmation de fermeture de projet en attente (Sprint 4) : même esprit
    /// que `confirm_quit`, mais pour « Fermer le projet » plutôt que quitter
    /// l'application — posé par `request_close_project` si `scene_dirty`.
    pub confirm_close_project: bool,
    /// Dernier autosave effectué cette session (Sprint 6) — `None` avant le
    /// premier. Sert à espacer les écritures de `AppState::AUTOSAVE_INTERVAL`
    /// (cf. `autosave::maybe_autosave`).
    last_autosave: Option<crate::time_compat::Instant>,
    /// Dernière sauvegarde automatique **réussie** (roadmap post-audit UX v2
    /// 2026-09-04, 6.2) — affichée discrètement dans la barre d'état ;
    /// `last_autosave` ci-dessus compte aussi les échecs (cadence des essais).
    last_autosave_ok: Option<crate::time_compat::Instant>,
    /// Autosave à proposer en restauration au démarrage (Sprint 6), posé une
    /// fois par `lib::run()` juste après la création de l'app (cf.
    /// `AppState::pending_autosave_recovery`). `None` : rien à proposer, ou
    /// modale déjà traitée (Restaurer/Ignorer, cf. `gfx::renderer`).
    pub pending_autosave_recovery: Option<std::path::PathBuf>,
    /// Raccourci clavier de fichier (Cmd+Maj+S / Cmd+O / Cmd+N, roadmap
    /// post-audit UX 2026-09-04, 1.1) posé par `lib.rs` et consommé par
    /// l'éditeur à la frame suivante : ces trois actions ouvrent un sélecteur
    /// ou une fenêtre egui, donc vivent côté `Editor`, pas ici. Cmd+S n'en a
    /// pas besoin (`save()` est appelé directement).
    pub pending_shortcut: Option<EditorShortcut>,
    /// Erreurs de script Lua du dernier tick, par index d'objet (roadmap
    /// post-audit UX 2026-09-04, 1.3) : recalculées à chaque tick par
    /// `run_object_scripts`, affichées en badge dans la hiérarchie et sous le
    /// champ Script de l'inspecteur. Le journal ne reçoit une ligne que quand le
    /// message d'un objet change (avant : une ligne par frame, ~60/s).
    pub script_errors: HashMap<usize, String>,
    /// Mode Player : écran d'accueil à afficher (pseudo, en ligne / seul,
    /// classe, salon) avant toute connexion — roadmap post-audit UX
    /// 2026-09-04, 2.1. Avant, le player se connectait au serveur public sous
    /// un pseudo aléatoire sans rien demander. Posé par `lib::make_app`,
    /// baissé par l'overlay (`editor::windows::player_welcome_window`).
    pub welcome_pending: bool,
    /// Pourquoi l'écran d'accueil est revenu (roadmap post-audit UX v2
    /// 2026-09-04, 2.4) : `Join` refusé par le serveur (version, pseudo,
    /// salon, serveur plein), serveur injoignable, reconnexion abandonnée —
    /// affiché sous les boutons de `player_welcome_window`. Effacé à la
    /// prochaine tentative de connexion (`connect_to_server_as`).
    pub welcome_error: Option<String>,
    /// Une rafale d'éditions par widgets (Inspecteur…) est en cours : posé
    /// quand l'empreinte UI change d'une frame à l'autre, levé dès une frame
    /// sans changement — cf. `push_ui_edit_undo` (roadmap post-audit UX
    /// 2026-09-04, 5.1). Une glissade de curseur = une seule entrée d'undo.
    pub ui_edit_active: bool,
    /// Clic droit dans la vue 3D (roadmap post-audit UX 2026-09-04, 5.4) :
    /// l'éditeur ouvre un menu contextuel à la position du pointeur à la
    /// frame suivante. Consommé par `gfx::renderer::frame`.
    pub context_menu_request: bool,
    /// Allié suivi par la caméra quand on est vaincu (roadmap post-audit UX
    /// 2026-09-04, 5.6) : index dans la liste triée des alliés vivants, la
    /// touche de saut passe au suivant — cf. `spectate_target`.
    pub spectate_cursor: usize,
    /// Au moins un `WindowEvent::Touch` reçu depuis le lancement (roadmap
    /// post-audit UX v2 2026-09-04, 1.1) — cf. `touch_ui_active`. Posé par
    /// `lib.rs`, jamais rebaissé : un écran tactile ne disparaît pas.
    pub touch_seen: bool,
    /// Tab maintenue en mode Player (roadmap v2 1.6) : le classement des
    /// joueurs s'affiche déplié tant que c'est vrai. Posé/levé par `lib.rs`
    /// **avant** egui, qui consommerait sinon Tab pour la navigation au focus.
    pub roster_held: bool,
    /// Marges sûres système en pixels physiques `[haut, droite, bas, gauche]`
    /// (roadmap post-audit UX v2 2026-09-04, 5.4) : `safeAreaInsets` sur iOS,
    /// rectangle de contenu sur Android, `env(safe-area-inset-*)` sur le web —
    /// `None` sur desktop ou tant que la plateforme n'a rien dit. Posé par
    /// `lib.rs`, converti en points et appliqué à tout le HUD par
    /// `Editor::run_player_overlay`.
    pub safe_insets_px: Option<[f32; 4]>,
    /// Sélection « primaire » (gizmo, inspecteur, surbrillance forte).
    pub selection: Option<usize>,
    /// Ensemble sélectionné (inclut la primaire) pour les opérations groupées.
    pub selected: Vec<usize>,
    /// Historique d'édition (presse-papiers, annuler/refaire) — cf. `EditHistoryState`.
    edit_history: EditHistoryState,
    pub playing: bool,
    /// Caméra libre (« vol libre »/noclip) de l'éditeur, hors Play : bascule au clavier
    /// (G), déplacement aux flèches + Espace/C, cf. `update_fly_cam`. Sans effet en Play
    /// (remis à `false` à l'entrée en Play, la caméra de jeu prenant le relais).
    pub fly_cam: bool,
    /// Caméra en vol au **clic droit tenu** dans la vue 3D (analyse comparative
    /// 2026-09-04, court terme — convention Unity/Godot) : tant que le bouton est
    /// enfoncé, la souris tourne la tête (`OrbitCamera::look_around`), WASD/flèches
    /// déplacent la caméra, E/Q montent/descendent, Maj accélère. Posé/relâché par
    /// la boucle d'événements (`lib.rs`) ; un clic droit sans glisser reste le menu
    /// contextuel. Complète `fly_cam` (bascule G, clavier seul) sans le remplacer.
    pub fly_look: bool,
    /// Maj tenue pendant `fly_look`/`fly_cam` : vitesse de vol ×3.
    pub fly_boost: bool,
    /// En pause : reste en mode Play mais gèle la simulation (scripts, physique, temps).
    pub paused: bool,
    /// Demande de fermeture de l'application (menu Fichier → Quitter ou bouton
    /// de fermeture de la fenêtre, une fois la confirmation passée le cas échéant).
    pub should_quit: bool,
    /// Scène modifiée depuis la dernière sauvegarde (Phase C, `sprint.19matin.md`).
    /// Posé par `push_undo` (toute opération annulable) et par la détection
    /// d'édition de champs UI (cf. `ui_scene_fingerprint`) ; remis à faux par une
    /// sauvegarde réussie, un chargement de scène et `clear_history` (démarrage).
    /// Approximation assumée : annuler jusqu'à l'état sauvegardé laisse le drapeau posé.
    pub scene_dirty: bool,
    /// Confirmation de fermeture en attente : la fermeture a été demandée alors
    /// que `scene_dirty` est posé — l'éditeur affiche la modale
    /// Enregistrer / Quitter sans enregistrer / Annuler au lieu de quitter.
    pub confirm_quit: bool,
    /// Mode « player » : pas d'éditeur (panneaux egui), démarre en Play.
    pub player: bool,
    /// Langue du texte runtime affiché en Play (Sprint 130) — pas l'éditeur, dont l'UI
    /// reste en français (outil de développement). Persistée dans `Settings::locale`.
    pub locale: locale::Locale,
    /// Touches de jeu résolues (`Settings::keyboard`, roadmap post-audit UX
    /// 2026-09-04, 5.3) — lues par `lib.rs` à chaque événement clavier.
    pub keys: input::ResolvedKeys,
    /// État courant des contrôles tactiles (joystick + boutons), lu par les scripts.
    pub input_state: PlayerInput,
    /// Entrées du **joueur 2** local (coop du plateformer 2D, `Platformer2D::coop`) :
    /// WASD au clavier, seconde manette — cf. `lib.rs` et `Controller::player_slot`.
    pub input_state2: PlayerInput,
    /// Manettes connectées et leur joueur (HUD « 🎮 Manettes »), publiées par
    /// `lib.rs` (`App::poll_gamepad`) ; `gamepad_swap_requested` : « Échanger
    /// J1 ↔ J2 » demandé par le panneau, consommé au prochain tour de boucle.
    pub gamepad_hud: GamepadHudInfo,
    pub gamepad_swap_requested: bool,
    /// Objets touchés par les entrées tactiles cette frame — cf. `TouchState`.
    touch: TouchState,
    /// Interpolation de la simulation à pas fixe — cf. `SimPosesState`.
    sim_poses: SimPosesState,
    /// Multiplicateur du temps simulé : 1.0 = normal, 0 = figé, &gt;1 = accéléré.
    /// N'affecte que le `dt` consommé par la physique/les scripts, jamais le FPS affiché
    /// ni le pas fixe lui-même (`FIXED_DT` reste 1/60 s : seul le nombre de pas exécutés
    /// par frame change). Utile pour déboguer la physique et le réseau au ralenti.
    pub time_scale: f32,
    /// Pas unique demandé pendant la pause (cf. `request_step`) : consommé
    /// (remis à `false`) au tout début du prochain `advance_play`.
    step_requested: bool,
    /// Segments de debug drawing : (début, fin, couleur), accumulés pendant la
    /// frame par le picking et le gameplay (`debug_line`/`debug_box`/`debug_sphere`), lus et
    /// vidés par `Renderer::render` après dessin — jamais persistants au-delà d'une frame.
    pub debug_lines: Vec<(Vec3, Vec3, [f32; 3])>,
    /// Session VR (roadmap VR, phase 4) : lacet de caméra imposé par le regard
    /// du joueur, appliqué juste avant les pas de simulation — **après** la
    /// caméra de jeu de la scène (`scene.game_camera`, qui réimpose son lacet à
    /// chaque frame) : le déplacement au stick, relatif à la caméra
    /// (`camera_relative_move`), va alors là où l'on regarde. `None` hors VR.
    pub vr_camera_yaw: Option<f32>,
    /// Session VR : tête et manettes (monde) exposées aux scripts par la table
    /// Lua `vr` (roadmap VR, phase 6), publiées avant chaque pas de scripts.
    /// `None` hors VR (`vr.active` = faux).
    pub vr_script: Option<script_ctx::VrScriptState>,
    /// Session VR : écouteur audio (position, direction du regard) — la tête,
    /// pas la caméra de jeu. `None` hors VR (la caméra fait foi).
    pub vr_listener: Option<(Vec3, Vec3)>,
    /// Temps de jeu (s) auquel tous les collectibles ont été ramassés (figé pour le HUD).
    win_time: Option<f32>,
    /// Partie perdue : le joueur a touché une zone mortelle (fige le jeu jusqu'au Stop).
    lost: bool,
    /// Score : nombre total de pièces ramassées dans la partie (bonus respawn inclus).
    score: u32,
    /// Mode plateformer 2D (`Scene::platformer`, réapparition instantanée) : morts
    /// de la partie en cours — survit à `restart_game` (c'est tout l'intérêt du
    /// compteur), remis à zéro à l'entrée en Play. Liaison HUD `Deaths`, global Lua `deaths`.
    deaths: u32,
    /// Point de réapparition courant (fonction Lua `checkpoint(x, y, z)`) : `None` =
    /// position de départ du snapshot de Play. Survit à `restart_game` comme `deaths`.
    checkpoint: Option<Vec3>,
    /// Séquence de mort en cours (mode plateformer 2D) : secondes restantes avant
    /// la réapparition — le joueur est masqué, ses débris volent, puis
    /// `rage_respawn`. `None` hors séquence.
    pending_respawn: Option<f32>,
    /// Position de la dernière mort (tombe posée à la réapparition).
    death_pos: Option<Vec3>,
    /// Cause de la dernière mort en mode plateformer 2D (nom de l'objet mortel,
    /// `chute`, `vie`) — Lua `death_cause`, cf. `script_ctx::set_death_info`.
    /// Distinct de `death_cause` (cause réseau, `net::protocol::DeathCause`).
    rage_death_cause: String,
    /// Position de la dernière mort, gardée après la réapparition (contrairement
    /// à `death_pos`, consommé par la tombe) — Lua `death_x`/`death_y`.
    rage_death_pos: Vec3,
    /// Cause imposée pour la prochaine mort (« abandon » via `restart_level`).
    rage_death_cause_override: Option<String>,
    /// Morts par joueur local (coop) et joueur mort en dernier (1 ou 2, 0 = aucun) —
    /// Lua `deaths_p1`/`deaths_p2`/`death_player`.
    deaths_by_slot: [u32; 2],
    death_player: u8,
    /// Hauteur orthographique imposée par `set_camera(h)` (plateformer 2D),
    /// `None` = celle de `GameCamera`.
    camera_zoom: Option<f32>,
    /// Fin (en `run_time`) du ralentissement posé par `slow(f, s)`.
    zone_slow_until: f32,
    /// Chrono de la partie (s) en mode plateformer 2D : cumule les pas fixes depuis
    /// l'entrée en Play — contrairement à `time`, ne repart PAS de zéro à chaque
    /// mort (`restart_game`). Remis à zéro par `new_run`. Exposé au HUD web et au
    /// classement (`window.__rusteegear_state`).
    run_time: f32,
    /// Anticipation caméra lissée du plateformer 2D (unités, signée), cf. le suivi
    /// caméra dans `advance_play`.
    camera_ahead: f32,
    /// Niveau de départ demandé (`--level=N` en natif, `window.__rusteegear_start_level`
    /// sur le web) : appliqué à l'entrée en Play (point de contrôle + téléportation),
    /// puis consommé.
    pub start_level: Option<u32>,
    start_level_pending: Option<u32>,
    /// Textes de HUD posés par les scripts (`hud_text(id, texte)`, mode plateformer
    /// 2D) : remplacent le contenu du widget `Text` d'id correspondant. Remis à
    /// zéro à l'entrée en Play seulement (une vanne de mort doit survivre à
    /// `restart_game`).
    pub hud_texts: std::collections::HashMap<String, String>,
    /// Course HerRoad en cours (`None` hors de la démo), cf. `app::race`.
    pub race: Option<race::RaceSession>,
    /// Dernière pose corporelle reçue (démo Rééducation, cf. `app::pose`) :
    /// alimentée par `set_pose` (export wasm `set_pose_landmarks`, tests),
    /// vieillie d'un pas à chaque `sim_step`, exposée aux scripts en `pose`.
    pub pose: pose::PoseFrame,
    /// Dernières mains reçues (doigts, `set_hands`), exposées aux scripts en `hand`.
    pub hands: pose::HandFrame,
    /// File d'événements de gameplay : noms émis pendant le tick courant
    /// (par un script via `emit("nom")`, ou par le moteur — ex. `score:N` à chaque
    /// point marqué), **délivrés aux scripts au tick fixe suivant** via
    /// `on_event("nom")` puis jetés — un événement se consomme en un tick, il ne
    /// s'accumule pas (sinon `on_event` resterait vrai pour toujours et la file
    /// grossirait sans borne). Le décalage d'un tick évite tout ordre de traitement
    /// intra-tick : peu importe quel objet émet ou écoute en premier dans la boucle
    /// des scripts, tous les auditeurs voient l'événement au même tick.
    game_events: Vec<String>,
    /// Zones de déclenchement actives au tick **précédent** (cf. `sim_step`) :
    /// indices d'objets `trigger` en contact avec le joueur au tick d'avant. Sert à
    /// détecter la sortie (`obj.exited`) — le tick où un objet quitte cet ensemble sans
    /// y être revenu — plutôt que de la déduire uniquement de `obj.triggered` qui ne
    /// dit que « en contact maintenant », jamais « vient de cesser de l'être ».
    trigger_prev: std::collections::HashSet<usize>,
    /// Créatures `Archetype::Furtive` déjà réveillées (Phase O Sprint 1,
    /// `sprint2audijeu0718.md`, GDD §5.4) : indices d'objets pour lesquels
    /// `Sfx::CreatureWake` a déjà été joué, pour ne le jouer **qu'une fois**
    /// par éveil — sans cette mémoire, le son rejouerait à chaque frame tant
    /// que le joueur reste à portée (`FURTIVE_DETECT_RANGE`), pas seulement
    /// au moment de la transition endormie → active. Même politique que
    /// `trigger_prev` ci-dessus (vidé à `restart_game`/à l'entrée en Play).
    furtive_awake: std::collections::HashSet<usize>,
    /// Variables de script persistantes, lues/écrites en Lua via
    /// `save.get("clé")`/`save.set("clé", valeur)` — contrairement à `game_events`,
    /// ne se vide jamais toute seule : c'est l'état que `runtime::savegame::SaveGame`
    /// capture/restaure (avec le score et les positions). Global au jeu, pas par objet
    /// : n'importe quel script peut lire ce qu'un autre a écrit le même tick ou avant.
    pub(crate) lua_vars: std::collections::HashMap<String, f64>,
    /// File de réapparition : (index de pièce, temps de jeu auquel la rendre visible).
    respawn_queue: Vec<(usize, f32)>,
    /// Sac du joueur : (sorte, quantité) par ordre de première découverte —
    /// cf. `app::inventory` (ramassage, empilement, utilisation des consommables).
    inventory: Vec<(crate::scene::ItemKind, u32)>,
    /// Niveau courant de la démo contrôleur (1-based).
    level: u32,
    /// « Aperçu mobile » : restreint la vue 3D à un écran de téléphone (letterbox).
    pub device_preview: bool,
    /// Orientation de l'aperçu mobile (portrait par défaut).
    pub device_portrait: bool,
    /// Région centrale 3D (hors panneaux) en pixels physiques `(x, y, w, h)`,
    /// remontée par l'éditeur ; base de l'aperçu mobile. `(0,0,0,0)` = plein écran.
    pub view_rect_px: (f32, f32, f32, f32),
    /// Barre de vie du HUD (0..1) pilotée par `set_health` ; `None` = pas de barre.
    pub hud_health: Option<f32>,
    /// Grâce d'apparition solo (s) : pendant ce délai après l'armement de la
    /// vie (`ensure_play_health`) ou un « Rejouer », les dégâts sont ignorés
    /// (roadmap post-audit UX v2 2026-09-04, 0.1 bis). Pendant de
    /// `network_spawn_grace` pour le joueur local.
    pub play_grace: f32,
    /// Qualité de rendu visée (cf. `build_config::RenderQuality`) : relue depuis la
    /// config persistée à chaque entrée en Play, pilote le nombre de lumières
    /// ponctuelles envoyées au shader (perf en mode interactif « Basse » qualité).
    pub render_quality: crate::app::build_config::RenderQuality,
    /// Bloom activé pour ce build (`build_config::BuildConfig::bloom`) :
    /// relu comme `render_quality` ci-dessus. Combiné à
    /// `RenderQuality::bloom_enabled()` (opt-out automatique sur qualité « Basse ») —
    /// les deux doivent être vrais pour que le renderer calcule le bloom.
    pub bloom_enabled: bool,
    /// Retours visuels HUD/caméra purement cosmétiques (flashs, secousse,
    /// bannières) — cf. `FxState`.
    pub fx: FxState,
    /// Cause résumée de notre dernière mort (Sprint 2, `sprint10audit.md`,
    /// GDD §16.5), affichée par `editor::hud::defeated_banner` tant qu'on
    /// reste spectateur — `None` par défaut ou si le serveur n'a diffusé
    /// aucune cause (ex. vie mise à 0 sans dégât mémorisé).
    pub death_cause: Option<crate::net::protocol::DeathCause>,
    /// Résumé par joueur de la dernière manche réseau décidée (Phase H,
    /// Sprint 1, GDD §9.2/§17.4), reçu via `GameEvent::Win`/`Lose`
    /// (`network_client::handle_server_msg`) — `None` avant la première
    /// manche décidée ou après `restart_game`. Affiché par
    /// `editor::hud::round_summary_banner` tant que présent.
    pub round_summary: Option<Vec<crate::net::protocol::RoundPlayerSummary>>,
    /// Issue de `round_summary` : `true` si diffusé par `GameEvent::Win`,
    /// `false` par `GameEvent::Lose` — sans signification si `round_summary`
    /// est `None`.
    pub round_summary_won: bool,
    /// Libellé du Contrat du jour rempli par la manche de `round_summary`
    /// (`GameEvent::Win::contract`, GDD §3.4/§3.5), `None` si aucun contrat
    /// n'a été rempli ou sur une défaite.
    pub round_contract_label: Option<&'static str>,
    /// Base visuelle (échelle, couleur) des objets avant application d'une
    /// silhouette de classe (v7, GDD §10.3, `apply_class_silhouette`) —
    /// mémorisée à la première application par indice d'objet, pour que
    /// réappliquer une silhouette (reconnexion, slot de fantôme réutilisé)
    /// reparte toujours du gabarit neutre au lieu de composer les facteurs.
    silhouette_base: std::collections::HashMap<usize, (Vec3, [f32; 3])>,
    /// XP cumulée du compte Firebase telle que connue du client : lue une
    /// fois à la connexion (`request_firebase_auth`, via `get_progress`),
    /// puis avancée localement à chaque résumé de manche — sert uniquement à
    /// détecter le franchissement d'un palier, la vérité comptable reste le
    /// serveur (`award_progress`). `None` = anonyme ou lecture échouée
    /// (aucune bannière plutôt qu'une fausse).
    pub firebase_xp: Option<u32>,
    /// Manche courante (1-based) d'un système de vagues (cf. `Combat::wave`) ; 0 = pas
    /// de système de manches dans la scène courante (les autres démos). Toutes les
    /// cibles de la manche courante vaincues ⇒ manche suivante révélée ; dernière
    /// manche vaincue ⇒ victoire (cf. `update_waves` dans `advance_play`).
    pub wave: u32,
    /// Objectif de la manche courante (Phase C, `sprint10audit.md`) : décide
    /// quelle condition de victoire/défaite `update_round` applique (cf.
    /// `app::combat`). Défaut `Vagues` (comportement historique, seul mode qui
    /// existait avant ce sprint) — zéro régression pour une scène/salon qui ne
    /// choisit pas de mode. Fixé côté salon multijoueur par `bin/server.rs::
    /// Lobby::objective` (propagé au `Join`, cf. `multiplayer::RoundObjective`) ;
    /// n'a d'effet que si la scène a un système de manches (`wave > 0`).
    pub objective: multiplayer::RoundObjective,
    /// Monde actuellement chargé localement (14 septembre 2026, multijoueur
    /// Rivière) : `Hameau` par défaut (comportement historique, seul monde
    /// qui existait avant ce jour) ; posé à `Riviere` par `load_riviere_demo`,
    /// remis à `Hameau` par `use_embedded_scene`/`use_embedded_scene_cached`.
    /// Décide, à connexion, dans quel salon partagé un code de salon vide
    /// atterrit (`resolve_lobby_code`, `app::network_client`) — sans lien
    /// avec `objective`, qui reste la condition de victoire *dans* un monde.
    pub world: multiplayer::WorldKind,
    /// Nombre de `GameEvent::PlayerDown` survenus depuis le début de la manche
    /// courante (Phase D, Sprint 9 de `sprint10audit.md` — contrat « Nuit
    /// blanche », GDD §3.4 : « gagnez sans qu'aucun Veilleur ne tombe »).
    /// Remis à zéro à chaque nouvelle manche (`AppState::new`, appelé par
    /// `Room::restart`) — jamais décrémenté : contrairement à `network_health`,
    /// une réanimation ultérieure ne doit pas effacer qu'une chute a eu lieu.
    pub player_down_count: u32,
    /// Nombre de réanimations **achevées** depuis le début de la manche
    /// courante (Phase D, Sprint 9 — contrat « La lande garde ses morts »,
    /// GDD §3.4 : « gagnez sans réanimation »). Distinct de `network_revive`
    /// (canal de réanimation *en cours*, purgé dès qu'elle se termine) : ce
    /// compteur, lui, persiste au-delà de la fin du canal.
    pub revives_completed: u32,
    /// La scène courante est-elle la démo contrôleur à niveaux (`Scene::controller_level`) ?
    /// Seule cette famille de scènes a un « niveau suivant » (cf. `next_level`) ; toute
    /// autre victoire (course infinie, tour, manches de zombies...) doit juste relancer
    /// la même scène au clic sur « Rejouer », pas basculer vers l'arène de combat.
    pub is_leveled_demo: bool,
    /// Attaque de corps-à-corps du joueur local (cooldown, missile en vol,
    /// préparation, reculs encaissés) — cf. `PlayerAttackState`.
    attack: PlayerAttackState,
    /// Clip de capacité actuellement forcé sur le joueur local (14 septembre
    /// 2026, kit 1-2-3-4 de `Scene::ability_bar` — cf.
    /// `AppState::apply_ability_animations`), `None` = locomotion normale.
    /// Purement visuel (ne touche ni aux dégâts ni aux cooldowns, déjà gérés
    /// par `update_attack`/`app::health`/`app::input`) : sert seulement à ne
    /// remettre `AnimationState::time` à 0 qu'au **front montant** (appui),
    /// pas à chaque tick tant que la touche reste tenue — sinon le clip
    /// resterait figé sur sa première image (`apply_locomotion` réécrit
    /// `clip`/`time` à chaque tick, cf. la doc de la fonction).
    player_ability_anim: Option<&'static str>,
    /// Objets dont le clip de capacité (Block/Attack/Cast/Dash) a été posé **ce
    /// tick** par `apply_ability_animations`/`update_network_ability_animations`
    /// : l'élection Walk/Idle de fin de `sim_step` les saute — sinon elle
    /// écrasait le clip chaque tick (`set_clip` remettait `time` à 0 : le coup
    /// restait figé sur sa première image, invisible, et le `Snapshot` ne
    /// diffusait jamais que Walk/Idle). Vidé au début de chaque tick.
    ability_anim_locked: Vec<usize>,
    /// Flash de dégât restant (s) par objet étiqueté d'une jauge de vie (cf.
    /// `world_labels::update_label_hit_flashes`).
    label_hit_flash: HashMap<usize, f32>,
    /// Vie vue au tick précédent par objet étiqueté (détection des pertes).
    label_last_health: HashMap<usize, f32>,
    /// État de simulation par joueur réseau (positions pilotées, vie, frags,
    /// classe, cooldowns...) — cf. `NetworkPlayersState`.
    network: NetworkPlayersState,
    /// Projectiles simulés (boules de feu, attaques à distance des
    /// créatures) — cf. `ProjectilesState`.
    projectiles: ProjectilesState,
    /// État du boss de fin de parcours de la démo Rivière (cf. `app::boss`) :
    /// visée/jets de son attaque à distance, séparé de `projectiles` (table
    /// dédiée, pas une extension de `creature_attack::RANGED_CREATURE_ATTACKS`
    /// — cf. la doc de `app::boss`).
    boss: boss::BossState,
    /// État du second boss de fin de parcours de la démo Rivière, « Le
    /// Roi-Champignon du Sous-bois » (cf. `app::boss2`) : zone de spores
    /// ancrée-joueur et invocation de couvée, séparé de `boss` (patron
    /// dupliqué, PAS une collection — cf. la doc de `app::boss2` pour la
    /// justification : deux mécaniques radicalement différentes, seulement
    /// 2 bosses prévus).
    boss2: boss2::Boss2State,
    /// Arme à distance équipée par le joueur local (indice dans
    /// `fireball::RANGED_WEAPONS`) : clavier 1/2/3, ou bouton tactile « Arme »
    /// qui cycle (cf. `Controller::weapon_button`). Envoyée au serveur à chaque
    /// `Input` quand ce client est en ligne.
    selected_weapon: usize,
    /// État du bouton tactile « Arme » à la frame précédente : le cycle ne se
    /// déclenche que sur le front montant (l'overlay réécrit `buttons` à chaque
    /// frame — sans ça, un appui ferait défiler toutes les armes en rafale).
    weapon_button_was_down: bool,
    /// Connexion réseau côté client (transport, statut, reconnexion, état
    /// local prédit) — cf. `NetConnectionState`.
    pub net_conn: NetConnectionState,
    /// Connexion Firebase du joueur local (sign in/up, uid, jeton) — cf.
    /// `FirebaseAuthState`.
    firebase: FirebaseAuthState,
    /// Panneaux Multijoueur alimentés en arrière-plan (chat, classement,
    /// présence en ligne) — cf. `NetPanelsState`.
    pub net_panels: NetPanelsState,
    /// Grille de référence au sol affichée en mode édition.
    pub show_grid: bool,
    /// Aimantation : les translations/rotations au gizmo s'alignent sur un pas
    /// (0.5 en position, 15° en rotation — cf. `picking::maybe_snap`/`maybe_snap_angle`).
    pub snap: bool,
    /// Touche modificatrice tenue (Ctrl) pendant un glissé de gizmo (Sprint 112) :
    /// inverse temporairement `snap` — permet un ajustement fin ponctuel sans
    /// changer le réglage persistant, ou l'inverse (aimanter ponctuellement sans
    /// l'activer globalement). Positionné par la plateforme (`set_snap_modifier`),
    /// jamais persisté (état d'entrée pure, comme `additive`).
    snap_modifier: bool,
    /// Vue de debug du rendu : Éclairé/Normales/Profondeur.
    pub debug_view: DebugView,
    pub camera: OrbitCamera,

    /// Mesure de performance par frame — cf. `PerfState`.
    perf: PerfState,

    // --- gizmo ---
    pub gizmo_mode: GizmoMode,
    /// Axe en cours de manipulation (0 = X, 1 = Y, 2 = Z).
    pub active_axis: Option<usize>,
    /// Lumière ponctuelle sélectionnée (déplaçable au gizmo) ; exclusif avec `selection`.
    pub selected_light: Option<usize>,
    /// Mécanique de glissé souris/gizmo — cf. `DragState`.
    drag: DragState,

    /// Interpréteur Lua et ses caches — cf. `ScriptingState`.
    scripting: ScriptingState,
    time: f32,

    // --- runtime Play ---
    was_playing: bool,
    play_snapshot: Vec<SceneObject>,
    physics: Option<crate::runtime::physics::Physics>,
    audio: crate::runtime::audio::Audio,
    /// Pool de particules CPU (Sprint 132) : émetteurs de `scene.objects`
    /// (`SceneObject::particle_emitter`) et rafales ponctuelles (couplage
    /// `wind()`, cf. `apply_script_outcomes`), avancé chaque pas fixe
    /// (`sim_step_inner`). Lu par le renderer (`gfx::renderer::sync`) pour
    /// bâtir les instances de billboards de la frame — champ public comme
    /// `scene`, pas d'accesseur dédié.
    pub particles: crate::runtime::particles::ParticlePool,

    // --- chargements asynchrones (import glTF, scène) ---
    async_load: AsyncLoadState,

    /// Génération asynchrone par IA (script, scène) — cf. `AiGenState`.
    pub ai: AiGenState,
}

/// Mode de manipulation du gizmo (touches W / E / R) ou outil de navigation
/// caméra (Main / Orbite / Loupe) — un seul outil actif à la fois, choisi dans
/// la barre d'outils.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GizmoMode {
    Translate,
    Rotate,
    Scale,
    /// 🖐 Main (touche Q) : glisser = pan de la caméra.
    Pan,
    /// 🔄 Orbite libre : glisser = yaw **et** pitch (contrairement à l'orbite
    /// par défaut, volontairement limitée au yaw).
    Orbit,
    /// 🔍 Loupe : glisser verticalement = zoom avant/arrière.
    Zoom,
}

impl GizmoMode {
    /// Outil de navigation caméra : pas de gizmo dessiné, pas de sélection au clic.
    pub fn is_nav(self) -> bool {
        matches!(self, GizmoMode::Pan | GizmoMode::Orbit | GizmoMode::Zoom)
    }
}

/// Vue de debug du rendu principal : remplace l'éclairage par une
/// visualisation directe d'une grandeur du pipeline. Encodé en `f32` (0/1/2) dans un canal
/// inutilisé de l'uniform d'éclairage (`SceneUniform::ambient.y`) plutôt que d'agrandir
/// l'uniform — cf. `write_uniforms` et `main.wgsl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum DebugView {
    #[default]
    Shaded,
    /// Normales monde, remappées en couleur (`n * 0.5 + 0.5`).
    Normals,
    /// Profondeur NDC brute (0 = près du plan proche, 1 = loin) — non linéarisée.
    Depth,
}

impl DebugView {
    pub(crate) fn as_uniform(self) -> f32 {
        match self {
            DebugView::Shaded => 0.0,
            DebugView::Normals => 1.0,
            DebugView::Depth => 2.0,
        }
    }

    pub const ALL: [DebugView; 3] = [DebugView::Shaded, DebugView::Normals, DebugView::Depth];

    pub fn label(self) -> &'static str {
        match self {
            DebugView::Shaded => "Éclairé",
            DebugView::Normals => "Normales",
            DebugView::Depth => "Profondeur",
        }
    }
}

/// Longueur (monde) des axes / rayon des anneaux du gizmo. Partagée picking ↔ rendu.
pub const GIZMO_LEN: f32 = 1.0;

/// Nombre de segments par anneau de rotation du gizmo. Partagé picking ↔ rendu
/// pour garantir une géométrie identique des deux côtés.
pub const RING_SEGMENTS: usize = 48;

/// Direction unitaire d'un axe du gizmo.
pub fn axis_dir(axis: usize) -> Vec3 {
    match axis {
        0 => Vec3::X,
        1 => Vec3::Y,
        _ => Vec3::Z,
    }
}

/// Base orthonormée (u, w) du plan perpendiculaire à un axe.
pub fn axis_basis(a: Vec3) -> (Vec3, Vec3) {
    let reference = if a.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    let u = a.cross(reference).normalize();
    let w = a.cross(u).normalize();
    (u, w)
}

impl AppState {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let (scene_tx, scene_rx) = channel();
        let (project_tx, project_rx) = channel();
        let (duplicate_tx, duplicate_rx) = channel();
        let (ai_tx, ai_rx) = channel();
        let (ai_scene_tx, ai_scene_rx) = channel();
        let (firebase_tx, firebase_rx) = channel();
        let (chat_tx, chat_rx) = channel();
        let (leaderboard_tx, leaderboard_rx) = channel();
        let (online_players_tx, online_players_rx) = channel();
        // Volumes musique/SFX (Sprint 104) : lus une fois ici plutôt qu'attendre
        // que l'utilisateur ouvre la fenêtre Paramètres et bouge un slider —
        // `Editor` (qui possède `Settings`) et `AppState` (qui possède `Audio`)
        // sont construits indépendamment, sans moment commun où propager
        // l'un vers l'autre autrement qu'en relisant `Settings::load()` ici.
        let mut audio = crate::runtime::audio::Audio::new();
        let initial_settings = crate::app::settings::Settings::load();
        audio.set_music_volume(initial_settings.music_volume);
        audio.set_sfx_volume(initial_settings.sfx_volume);
        audio.set_muted(initial_settings.muted);
        // Breakpoints Lua (Sprint 128) : hook installé une fois ici, sur l'instance
        // `Lua` partagée par tous les scripts d'objet — cf. la doc de
        // `scripting::LuaBreakpoints` pour ce que « pause » signifie concrètement
        // dans ce moteur (pas de coroutines pour les scripts d'objet).
        #[cfg(not(target_arch = "wasm32"))]
        let lua = Lua::new();
        #[cfg(not(target_arch = "wasm32"))]
        if let Err(e) = scripting::sandbox(&lua) {
            log::error!("Bac à sable Lua incomplet : {e}");
        }
        #[cfg(not(target_arch = "wasm32"))]
        let lua_breakpoints = scripting::LuaBreakpoints::new();
        #[cfg(not(target_arch = "wasm32"))]
        if let Err(e) = lua_breakpoints.install(&lua) {
            log::warn!("Breakpoints Lua indisponibles : {e}");
        }
        #[cfg(target_arch = "wasm32")]
        let mut lua_web = rilua::Lua::new().unwrap_or_else(|e| {
            // Jamais observé en pratique (`Lua::new()` échoue seulement si l'allocation
            // initiale du GC échoue) — `expect`-like mais loggé plutôt qu'une panique
            // muette, un état `Lua` par défaut minimal reste préférable à planter tout
            // le player web pour ça.
            log::error!("Initialisation rilua impossible : {e}");
            rilua::Lua::new_empty()
        });
        // GC incrémental désactivé (Sprint 137, constaté en prod : « string expected,
        // got collected string ») : `Table::raw_set`/`create_string` (l'API bas niveau
        // utilisée par `scripting_web`, seule disponible hors bytecode Lua) n'appliquent
        // aucun write barrier — une valeur fraîchement écrite dans une table déjà
        // « noire » (déjà scannée par un cycle incrémental précédent) peut donc être
        // ramassée avant d'être relue. `scripting_web::run_script_web` déclenche des
        // collectes complètes périodiques à la place (`full_gc`, cf. sa doc) : une
        // collecte complète repart de zéro et n'a pas cet écueil.
        #[cfg(target_arch = "wasm32")]
        lua_web.gc_stop();
        #[cfg(target_arch = "wasm32")]
        scripting_web::sandbox(&mut lua_web);
        AppState {
            scene: Scene::demo(),
            selection: None,
            selected: Vec::new(),
            playing: false,
            fly_cam: false,
            fly_look: false,
            fly_boost: false,
            paused: false,
            should_quit: false,
            scene_dirty: false,
            confirm_quit: false,
            player: false,
            locale: initial_settings.locale,
            keys: input::ResolvedKeys::from_bindings(&initial_settings.keyboard),
            input_state: PlayerInput::default(),
            input_state2: PlayerInput::default(),
            gamepad_hud: GamepadHudInfo::default(),
            gamepad_swap_requested: false,
            touch: TouchState {
                tapped_obj: None,
                touched_obj: None,
                touch_started_obj: None,
                touch_ended_obj: None,
            },
            sim_poses: SimPosesState {
                sim_accumulator: 0.0,
                sim_prev_poses: Vec::new(),
                sim_curr_poses: Vec::new(),
                sim_render_poses: Vec::new(),
            },
            time_scale: 1.0,
            step_requested: false,
            debug_lines: Vec::new(),
            vr_camera_yaw: None,
            vr_script: None,
            vr_listener: None,
            win_time: None,
            lost: false,
            score: 0,
            deaths: 0,
            checkpoint: None,
            pending_respawn: None,
            death_pos: None,
            rage_death_cause: String::new(),
            rage_death_pos: Vec3::ZERO,
            rage_death_cause_override: None,
            deaths_by_slot: [0, 0],
            death_player: 0,
            camera_zoom: None,
            zone_slow_until: 0.0,
            run_time: 0.0,
            camera_ahead: 0.0,
            start_level: None,
            start_level_pending: None,
            hud_texts: std::collections::HashMap::new(),
            race: None,
            pose: pose::PoseFrame::default(),
            hands: pose::HandFrame::default(),
            game_events: Vec::new(),
            trigger_prev: std::collections::HashSet::new(),
            furtive_awake: std::collections::HashSet::new(),
            lua_vars: std::collections::HashMap::new(),
            respawn_queue: Vec::new(),
            inventory: Vec::new(),
            level: 1,
            device_preview: false,
            device_portrait: true,
            view_rect_px: (0.0, 0.0, 0.0, 0.0),
            hud_health: None,
            play_grace: 0.0,
            render_quality: crate::app::build_config::BuildConfig::load().render_quality,
            bloom_enabled: crate::app::build_config::BuildConfig::load().bloom,
            fx: FxState {
                reduce_shake: initial_settings.reduce_shake,
                mouse_sensitivity: initial_settings.mouse_sensitivity,
                ..FxState::default()
            },
            death_cause: None,
            round_summary: None,
            round_summary_won: false,
            round_contract_label: None,
            silhouette_base: std::collections::HashMap::new(),
            firebase_xp: None,
            wave: 0,
            objective: multiplayer::RoundObjective::default(),
            world: multiplayer::WorldKind::default(),
            player_down_count: 0,
            revives_completed: 0,
            is_leveled_demo: false,
            attack: PlayerAttackState {
                attack_cooldown_remaining: 0.0,
                attack_projectile: None,
                attack_charge: None,
                stagger: Vec::new(),
                dash_cooldown_remaining: 0.0,
                roll_anim_remaining: 0.0,
                roll_velocity: Vec3::ZERO,
                swing_anim_remaining: 0.0,
                cast_anim_remaining: 0.0,
                attack_was_down: false,
                cast_was_down: false,
            },
            player_ability_anim: None,
            ability_anim_locked: Vec::new(),
            label_hit_flash: HashMap::new(),
            label_last_health: HashMap::new(),
            network: NetworkPlayersState {
                network_players: HashMap::new(),
                network_inputs: HashMap::new(),
                network_attack_cooldowns: HashMap::new(),
                network_health: HashMap::new(),
                network_kills: HashMap::new(),
                network_assists: HashMap::new(),
                damage_contributions: HashMap::new(),
                network_classes: HashMap::new(),
                network_max_health: HashMap::new(),
                network_spawn_grace: HashMap::new(),
                network_revive: HashMap::new(),
                bite_cooldowns: HashMap::new(),
                recent_damage: HashMap::new(),
                network_dash_cooldowns: HashMap::new(),
                network_ability_anims: HashMap::new(),
                network_respawn_timers: HashMap::new(),
            },
            projectiles: ProjectilesState {
                fireballs: Vec::new(),
                fireball_cooldowns: HashMap::new(),
                fireball_pool: Vec::new(),
                net_projectiles: Vec::new(),
                creature_ranged: creature_attack::default_states(),
                creature_shots: Vec::new(),
                creature_shot_pool: Vec::new(),
                net_creature_shots: Vec::new(),
            },
            boss: boss::BossState::default(),
            boss2: boss2::Boss2State::default(),
            selected_weapon: 0,
            weapon_button_was_down: false,
            net_conn: NetConnectionState {
                pending_net_events: Vec::new(),
                #[cfg(not(target_os = "ios"))]
                net_client: None,
                net_player_id: None,
                net_status: String::new(),
                remote_players: HashMap::new(),
                ghost_free_list: Vec::new(),
                net_visibility_dirty: false,
                net_creature_last_snapshot: HashMap::new(),
                #[cfg(not(target_os = "ios"))]
                net_local_interp: crate::net::interpolation::RemoteEntity::default(),
                #[cfg(not(target_os = "ios"))]
                net_local_health: None,
                #[cfg(not(target_os = "ios"))]
                net_local_kills: None,
                #[cfg(not(target_os = "ios"))]
                net_local_assists: None,
                #[cfg(not(target_os = "ios"))]
                net_local_history: std::collections::VecDeque::new(),
                #[cfg(not(target_os = "ios"))]
                net_last_input_sent: None,
                #[cfg(not(target_os = "ios"))]
                net_last_server_msg: None,
                #[cfg(not(target_os = "ios"))]
                net_last_connect: None,
                #[cfg(not(target_os = "ios"))]
                net_reconnect: None,
                #[cfg(not(target_os = "ios"))]
                net_connect_started: None,
                #[cfg(not(target_os = "ios"))]
                net_ping_epoch: crate::time_compat::Instant::now(),
                #[cfg(not(target_os = "ios"))]
                net_last_ping_sent: None,
                #[cfg(not(target_os = "ios"))]
                net_rtt_ms: None,
            },
            firebase: FirebaseAuthState {
                firebase_uid: None,
                firebase_busy: false,
                firebase_tx,
                firebase_rx,
                firebase_id_token: None,
            },
            net_panels: NetPanelsState {
                chat_messages: Vec::new(),
                chat_busy: false,
                chat_tx,
                chat_rx,
                leaderboard: Vec::new(),
                leaderboard_busy: false,
                leaderboard_tx,
                leaderboard_rx,
                online_players: Vec::new(),
                online_players_busy: false,
                online_players_tx,
                online_players_rx,
            },
            show_grid: true,
            snap: false,
            snap_modifier: false,
            debug_view: DebugView::default(),
            camera: OrbitCamera::new(1.0),
            perf: PerfState {
                viewport: (1.0, 1.0),
                last_frame: Instant::now(),
                fps: 0.0,
                perf_window_start: Instant::now(),
                perf_window_worst_dt: 0.0,
                perf_window_worst_sim: 0.0,
                sim_scripts_ms: 0.0,
                sim_physics_ms: 0.0,
                last_slow_step_log: None,
            },
            gizmo_mode: GizmoMode::Translate,
            active_axis: None,
            selected_light: None,
            drag: DragState {
                dragging: false,
                pan_dragging: false,
                last_cursor: None,
                press_cursor: None,
                drag_start_t: 0.0,
                drag_start_angle: 0.0,
                drag_orig_pos: Vec3::ZERO,
                drag_orig_rot: Quat::IDENTITY,
                drag_orig_scale: Vec3::ONE,
                drag_orig_positions: Vec::new(),
                drag_orig_transforms: Vec::new(),
                drag_pivot: Vec3::ZERO,
                additive: false,
                drag_light: None,
                undo_pending: false,
            },
            edit_history: EditHistoryState {
                clipboard: Vec::new(),
                undo_stack: VecDeque::new(),
                redo_stack: Vec::new(),
            },
            scripting: ScriptingState {
                #[cfg(not(target_arch = "wasm32"))]
                lua,
                #[cfg(not(target_arch = "wasm32"))]
                lua_breakpoints,
                #[cfg(not(target_arch = "wasm32"))]
                script_cache: HashMap::new(),
                #[cfg(target_arch = "wasm32")]
                lua_web,
                #[cfg(target_arch = "wasm32")]
                script_cache_web: HashMap::new(),
            },
            time: 0.0,
            was_playing: false,
            play_snapshot: Vec::new(),
            physics: None,
            audio,
            particles: crate::runtime::particles::ParticlePool::default(),
            async_load: AsyncLoadState {
                import_tx: tx,
                import_rx: rx,
                scene_load_tx: scene_tx,
                scene_load_rx: scene_rx,
                imported_dirty: false,
                project_tx,
                project_rx,
                project_outcome: None,
                duplicate_tx,
                duplicate_rx,
                busy: None,
                importing: Vec::new(),
            },
            ai: AiGenState {
                ai_tx,
                ai_rx,
                ai_busy: false,
                ai_scene_tx,
                ai_scene_rx,
                ai_scene_replace: true,
            },
            current_project: None,
            scene_file: None,
            editor_welcome_pending: false,
            edit_context: None,
            confirm_close_project: false,
            last_autosave: None,
            last_autosave_ok: None,
            pending_autosave_recovery: None,
            pending_shortcut: None,
            script_errors: HashMap::new(),
            welcome_pending: false,
            welcome_error: None,
            ui_edit_active: false,
            context_menu_request: false,
            spectate_cursor: 0,
            touch_seen: false,
            roster_held: false,
            safe_insets_px: None,
        }
    }

    /// Lance une génération de scène par IA (thread de fond). `replace` = remplace la
    /// scène ; sinon ajoute les objets générés à la scène actuelle.
    pub fn request_ai_scene(&mut self, req: ai::AiRequest, replace: bool) {
        if self.ai.ai_busy {
            return;
        }
        self.ai.ai_busy = true;
        self.ai.ai_scene_replace = replace;
        let tx = self.ai.ai_scene_tx.clone();
        std::thread::spawn(move || {
            let result = ai::generate_scene_json(&req).and_then(|j| Scene::from_ai_json(&j));
            let _ = tx.send(result);
        });
    }

    /// Lance une génération de script Lua par IA (thread de fond) pour l'objet `idx`.
    pub fn request_ai_script(&mut self, idx: usize, req: ai::AiRequest) {
        if self.ai.ai_busy {
            return;
        }
        self.ai.ai_busy = true;
        let tx = self.ai.ai_tx.clone();
        std::thread::spawn(move || {
            let result = ai::generate_lua(&req);
            let _ = tx.send((idx, result));
        });
    }

    /// Applique un script généré par IA s'il est prêt (à appeler chaque frame).
    fn poll_ai(&mut self) {
        while let Ok((idx, result)) = self.ai.ai_rx.try_recv() {
            self.ai.ai_busy = false;
            match result {
                Ok(script) if idx < self.scene.objects.len() => {
                    self.push_undo();
                    self.scene.objects[idx].script = script;
                    log::info!("Script généré par IA appliqué à l'objet {idx}");
                }
                Ok(_) => {} // l'objet a disparu entre-temps
                Err(e) => log::error!("Génération IA : {e}"),
            }
        }
        while let Ok(result) = self.ai.ai_scene_rx.try_recv() {
            self.ai.ai_busy = false;
            match result {
                Ok(mut scene) => {
                    self.push_undo();
                    if self.ai.ai_scene_replace {
                        self.scene = scene;
                        log::info!("Scène générée par IA appliquée");
                    } else {
                        // Ajout : on intègre les objets et lumières générés à la scène actuelle.
                        let n = scene.objects.len();
                        self.scene.objects.append(&mut scene.objects);
                        self.scene.point_lights.append(&mut scene.point_lights);
                        log::info!("{n} objet(s) ajouté(s) par IA à la scène");
                    }
                    self.async_load.imported_dirty = true;
                    self.clear_selection();
                }
                Err(e) => log::error!("Génération de scène IA : {e}"),
            }
        }
    }

    /// Indique (et réinitialise) si la scène vient d'être remplacée par un Load :
    /// le renderer s'en sert pour reconstruire ses meshes GPU importés.
    pub fn take_imported_dirty(&mut self) -> bool {
        std::mem::take(&mut self.async_load.imported_dirty)
    }

    /// Images par seconde lissées, pour le bandeau d'état de l'éditeur.
    pub fn fps(&self) -> f32 {
        self.perf.fps
    }

    /// Vrai quand l'app doit rendre en continu (animation Play ou interaction en cours) :
    /// la boucle d'événements reste en `Poll`. Sinon elle peut throttler (économie CPU).
    pub fn is_active(&self) -> bool {
        (self.playing && !self.paused) || self.drag.dragging || self.active_axis.is_some()
    }

    /// Joue immédiatement un fichier son (bouton de test / scripts).
    pub fn play_audio(&mut self, path: &str) {
        self.audio.play(path);
    }

    /// Volume (0..1) de la piste musique/ambiance (Sprint 104, persisté dans
    /// `Settings::music_volume`).
    pub fn set_music_volume(&mut self, v: f32) {
        self.audio.set_music_volume(v);
    }

    /// Volume (0..1) de la piste effets sonores (Sprint 104, persisté dans
    /// `Settings::sfx_volume`).
    pub fn set_sfx_volume(&mut self, v: f32) {
        self.audio.set_sfx_volume(v);
    }

    /// Coupe/rétablit tout le son (touche `0`, bouton 🔇 du HUD — roadmap
    /// post-audit UX v2 2026-09-04, 5.5), persisté dans `Settings::muted` ;
    /// les volumes réglés sont conservés derrière.
    pub fn set_muted(&mut self, muted: bool) {
        self.audio.set_muted(muted);
    }

    /// Langue du texte runtime (Sprint 130, persistée dans `Settings::locale`).
    pub fn set_locale(&mut self, l: locale::Locale) {
        self.locale = l;
    }

    /// Réduction du screen-shake (PHASE I Sprint 1, persistée dans
    /// `Settings::reduce_shake`).
    pub fn set_reduce_shake(&mut self, v: bool) {
        self.fx.reduce_shake = v;
    }

    /// Qualité de rendu choisie par le joueur (roadmap.md, audit UX
    /// 2026-09-15, persistée dans `Settings::render_quality`). Effet
    /// immédiat sur `light_budget()`/`bloom_enabled()`, lus chaque frame
    /// depuis ce champ (cf. `gfx::renderer::sync`/`frame`) ; `msaa_samples()`
    /// et `shadow_size()` restent figés jusqu'au prochain lancement (lus une
    /// seule fois à la création du renderer, cf.
    /// `gfx::renderer::resources::new_impl`).
    pub fn set_render_quality(&mut self, v: build_config::RenderQuality) {
        self.render_quality = v;
    }

    /// Remapping clavier (Paramètres › Clavier) — cf. `keys`.
    pub fn set_keyboard_bindings(&mut self, b: &settings::KeyboardBindings) {
        self.keys = input::ResolvedKeys::from_bindings(b);
    }

    pub fn set_gizmo_mode(&mut self, mode: GizmoMode) {
        self.gizmo_mode = mode;
    }

    /// Le prochain clic de sélection sera additif (Cmd/Maj enfoncé), positionné par la plateforme.
    pub fn set_additive(&mut self, additive: bool) {
        self.drag.additive = additive;
    }

    /// Touche modificatrice de snap (Ctrl) tenue ou non, positionné par la
    /// plateforme à chaque mouvement de souris — cf. doc de `snap_modifier`.
    pub fn set_snap_modifier(&mut self, held: bool) {
        self.snap_modifier = held;
    }

    /// Snap effectif pour le glissé de gizmo en cours : `snap` inversé par la
    /// touche modificatrice tenue (Blender : Ctrl bascule temporairement l'état
    /// affiché par le bouton 🧲, sans le modifier).
    pub(crate) fn effective_snap(&self) -> bool {
        self.snap ^ self.snap_modifier
    }

    /// Demande la fermeture de l'application (traitée par la boucle d'événements).
    /// Si la scène a des modifications non sauvegardées en mode éditeur, ouvre la
    /// confirmation (`confirm_quit`) au lieu de quitter — le mode player n'édite
    /// pas la scène, il quitte toujours directement.
    pub fn request_quit(&mut self) {
        if self.scene_dirty && !self.player {
            self.confirm_quit = true;
        } else {
            self.should_quit = true;
        }
    }

    /// Bascule la caméra libre de l'éditeur (touche G) : permet de survoler toute la
    /// carte sans contrainte, hors Play — cf. `fly_cam`/`update_fly_cam`. Sans effet en
    /// Play (la caméra suit alors le joueur/la caméra de jeu).
    /// Bascule la pause en Play/Player (touche Échap, cf. `Phase J` de
    /// `sprintreflecion.md`) — même champ `paused` déjà gelé par `advance_play`
    /// et `is_active`, réutilisé tel quel plutôt qu'un second mécanisme de gel.
    /// Sans effet hors Play (rien à mettre en pause).
    pub fn toggle_pause(&mut self) {
        // Écran d'accueil ouvert (roadmap post-audit UX v2 2026-09-04, 1.4) :
        // le jeu est déjà gelé derrière, Échap ne doit pas le relancer.
        if self.playing && !self.welcome_pending {
            self.paused = !self.paused;
        }
    }

    /// L'interface tactile est-elle celle à dessiner (roadmap post-audit UX v2
    /// 2026-09-04, 1.1) ? Vrai sur Android/iOS d'office, ailleurs dès qu'un
    /// doigt a touché l'écran (`touch_seen`). Un seul critère pour le stick et
    /// les boutons (`editor::hud::mobile_overlay`), la section « Tactile » de
    /// l'aide, la légende de la carte et le texte spectateur — avant, tout
    /// dépendait de `scene.mobile.any()`, donc un desktop à la souris voyait un
    /// stick et l'aide tactile dès que la scène déclarait des boutons.
    pub fn touch_ui_active(&self) -> bool {
        cfg!(any(target_os = "android", target_os = "ios")) || self.touch_seen
    }

    /// Sensibilité souris (Paramètres), bornée à [0.2, 4] — cf. `mouse_sensitivity`.
    pub fn set_mouse_sensitivity(&mut self, v: f32) {
        self.fx.mouse_sensitivity = if v.is_finite() {
            v.clamp(0.2, 4.0)
        } else {
            1.0
        };
    }

    /// Mouvement souris pendant le clic droit tenu (`fly_look`) : tourne la tête
    /// autour de l'œil, hors Play et hors mode Player seulement — en Play la caméra
    /// de jeu/le suivi joueur gardent la main, comme pour `fly_cam`.
    pub fn fly_look_delta(&mut self, dx: f32, dy: f32) {
        if self.fly_look && !self.playing && !self.player {
            self.camera.look_around(dx, dy);
        }
    }

    pub fn toggle_fly_cam(&mut self) {
        if !self.playing {
            self.fly_cam = !self.fly_cam;
            log::info!(
                "Caméra libre : {}",
                if self.fly_cam {
                    "activée"
                } else {
                    "désactivée"
                }
            );
        }
    }

    /// Définit la caméra de jeu depuis le point de vue actuel (orbite éditeur).
    pub fn set_game_camera(&mut self) {
        self.push_undo();
        self.scene.game_camera = Some(GameCamera {
            target: self.camera.target.to_array(),
            yaw: self.camera.yaw,
            pitch: self.camera.pitch,
            distance: self.camera.distance,
            // Conserve un éventuel réglage orthographique posé dans l'inspecteur.
            ortho_height: self
                .scene
                .game_camera
                .map(|g| g.ortho_height)
                .unwrap_or(0.0),
            min_width: self.scene.game_camera.map(|g| g.min_width).unwrap_or(0.0),
        });
        log::info!("Caméra de jeu définie sur la vue actuelle");
    }

    /// Retire la caméra de jeu (la vue Play repart de l'orbite éditeur).
    pub fn clear_game_camera(&mut self) {
        self.push_undo();
        self.scene.game_camera = None;
    }

    /// Indices de scène des autres joueurs réseau (« fantômes ») : leur pose est posée
    /// chaque frame par l'interpolation réseau (cf. `poll_network`), jamais par la
    /// simulation locale — l'interpolation de rendu ne doit pas y toucher.
    fn remote_player_scene_indices(&self) -> std::collections::HashSet<usize> {
        self.net_conn
            .remote_players
            .values()
            .map(|rp| rp.scene_index)
            .collect()
    }

    /// La partie est-elle perdue (joueur entré dans une zone mortelle) ?
    pub fn is_lost(&self) -> bool {
        self.lost
    }

    /// Morts de la partie en cours (mode plateformer 2D, cf. `deaths`).
    /// Cause de la dernière mort (plateformer 2D), cf. `rage_death_cause`.
    pub fn rage_death_cause(&self) -> &str {
        &self.rage_death_cause
    }

    /// Rejouer le niveau courant (touche R / bouton tactile « Rejouer » / Lua
    /// `restart()`) : la séquence de mort habituelle, comptée comme une mort.
    pub fn restart_level(&mut self) {
        if self.pending_respawn.is_some() || !self.playing {
            return;
        }
        // Vrai joueur pilotable seulement (`player_indices`) : `player_position`
        // retombe sur le premier objet scripté quelconque, et ferait « mourir »
        // en débris un décor (le premier tube du carillon à billes).
        if let Some(p) = self
            .player_indices()
            .first()
            .map(|&i| self.scene.objects[i].transform.position)
        {
            self.rage_death_cause_override = Some("abandon".to_string());
            self.rage_death_start(p);
        } else {
            // Scène sans joueur (carillon à billes, mécanisme qui tourne en
            // boucle) : rien à faire « mourir », on rejoue la scène telle quelle.
            self.restart_game();
        }
    }

    pub fn deaths(&self) -> u32 {
        self.deaths
    }

    /// Chrono de la partie en cours (s), cf. `run_time`.
    pub fn run_time(&self) -> f32 {
        self.run_time
    }

    /// Niveau courant du plateformer 2D : index du bloc de 40 unités sur X où se
    /// trouve le joueur (même découpage que `build_scene.py` du jeu RageQuit).
    pub fn platformer_level(&self) -> Option<u32> {
        let pl = self.scene.platformer?;
        let p = self.player_position().or(self.checkpoint)?;
        Some(((p.x + 5.0) / pl.level_spacing.max(1.0)).floor().max(0.0) as u32)
    }

    /// Nouvelle partie après une victoire (« Rejouer ») : morts, chrono, point de
    /// contrôle, textes HUD et tombes repartent de zéro — sans quitter le Play.
    pub fn new_run(&mut self) {
        self.deaths = 0;
        self.run_time = 0.0;
        self.checkpoint = None;
        self.pending_respawn = None;
        self.death_pos = None;
        self.hud_texts.clear();
        self.play_snapshot.retain(|o| o.name != "Tombe");
        self.scene.objects.retain(|o| o.name != "Tombe");
    }

    /// Reçoit une pose corporelle « à plat » (`33 × 4` flottants, ordre
    /// MediaPipe ; tranche vide = personne non détectée) — cf. `pose::PoseFrame::
    /// apply_flat`. Appelé par l'export wasm `set_pose_landmarks` (`lib.rs`) à
    /// chaque inférence de la page web, ou directement par un test.
    pub fn set_pose(&mut self, flat: &[f32]) {
        self.pose.apply_flat(flat);
    }

    /// Reçoit les mains « à plat » (`n × 64` flottants, cf. `pose::HandFrame::
    /// apply_flat`) — export wasm `set_hand_landmarks`, ou un test.
    pub fn set_hands(&mut self, flat: &[f32]) {
        self.hands.apply_flat(flat);
    }

    /// Valeur d'une variable de script (`save.get`/`save.set`), `None` si jamais
    /// écrite — lecture seule, pour les exemples et outils hors crate (ex.
    /// `examples/gen_reeduc_preview.rs`).
    pub fn script_var(&self, key: &str) -> Option<f64> {
        self.lua_vars.get(key).copied()
    }

    /// Écrit une variable de script (`save.get` la lira au prochain tick) — export
    /// wasm `set_script_var` : la page hôte pousse ses réglages (rythme, amplitude,
    /// durée, ambiance) au script directeur sans passer par un widget HUD.
    pub fn set_script_var(&mut self, key: &str, value: f64) {
        self.lua_vars.insert(key.to_string(), value);
    }

    /// Variables de script destinées à une page hôte : toutes les clés `ui_*`
    /// (convention des scripts qui exposent leur état, cf. `docs/REEDUCATION.md`),
    /// triées pour une sortie stable. Publiées chaque image sur le web
    /// (`window.__rusteegear_vars`).
    pub fn ui_vars(&self) -> Vec<(&str, f64)> {
        let mut out: Vec<(&str, f64)> = self
            .lua_vars
            .iter()
            .filter(|(k, _)| k.starts_with("ui_"))
            .map(|(k, v)| (k.as_str(), *v))
            .collect();
        out.sort_by(|a, b| a.0.cmp(b.0));
        out
    }

    /// Temps à afficher au HUD chrono : figé à la victoire, sinon temps de jeu courant.
    /// `None` si la scène n'a pas de collectibles ou si on n'est pas en Play.
    pub fn hud_timer(&self) -> Option<f32> {
        if !self.playing || self.scene.collectibles().is_none() {
            return None;
        }
        Some(self.win_time.unwrap_or(self.time))
    }

    /// Objet « joueur » : pilotable (joystick/gyro) en priorité, sinon premier objet
    /// scripté, sinon premier objet. Base commune à `player_position` et à la résolution
    /// d'attaque (bouton/portée propres à cet objet).
    fn player_object(&self) -> Option<&SceneObject> {
        self.player_index().map(|i| &self.scene.objects[i])
    }

    /// Indice de l'objet « joueur » : cf. `player_object`. `pub` depuis le pont
    /// de pilotage (`crate::pilot`, verbe `player`).
    pub fn player_index(&self) -> Option<usize> {
        // `o.visible` : exclut un objet masqué (cf. `AppState::despawn_network_player`,
        // ou le gabarit caché par `spawn_network_player` une fois un vrai joueur
        // réseau présent) — sans ce filtre, un gabarit inerte resterait « le
        // joueur » pour l'IA/la victoire-défaite même après avoir été masqué,
        // cf. AUDIT_MMORPG.md.
        self.scene
            .objects
            .iter()
            .position(|o| o.visible && o.controller.as_ref().is_some_and(|c| c.input || c.gyro))
            .or_else(|| {
                // Séquence de mort du plateformer 2D (`pending_respawn`) : le
                // joueur pilotable est masqué le temps des débris — surtout pas de
                // repli sur un objet scripté quelconque (un piège serait « le
                // joueur » : zones mortelles, ramassage et portes réagiraient).
                if self.pending_respawn.is_some() {
                    return None;
                }
                // Exclut les monstres (`ai_chaser`) et cibles de combat
                // (`combat.attackable`) : ils portent aussi un script (leur
                // logique de dégâts/couleur), donc sans cette exclusion, un
                // monstre pouvait être désigné « le joueur » dès qu'aucun objet
                // pilotable n'était visible (ex. avant qu'un joueur réseau ne
                // rejoigne un serveur headless), cf. AUDIT_MMORPG.md.
                self.scene.objects.iter().position(|o| {
                    o.visible
                        && !o.script.trim().is_empty()
                        && o.ai_chaser.is_none()
                        && !o.combat.as_ref().is_some_and(|c| c.attackable)
                })
            })
        // Pas de repli sur « le premier objet de la scène » (retiré, cf.
        // AUDIT_MMORPG.md) : un tel repli désignait parfois un décor statique
        // (ex. le sol) comme « le joueur » — son AABB, souvent immense pour un
        // sol, chevauche alors tous les monstres et déclenche leurs scripts de
        // dégâts en même temps. `None` (aucun joueur trouvable) doit laisser
        // l'IA/les déclencheurs inactifs, pas désigner un objet au hasard.
    }

    /// Tous les joueurs locaux visibles (coop du plateformer 2D), par slot croissant
    /// — `player_index()` reste « le joueur » pour l'IA, la victoire et le réseau.
    /// Hors coop, seul le slot 0 compte.
    pub fn player_indices(&self) -> Vec<usize> {
        let coop = self.scene.platformer.is_some_and(|p| p.coop);
        let mut v: Vec<(u8, usize)> = self
            .scene
            .objects
            .iter()
            .enumerate()
            .filter_map(|(i, o)| {
                let c = o.controller.as_ref()?;
                (o.visible && c.input && (coop || c.player_slot == 0)).then_some((c.player_slot, i))
            })
            .collect();
        v.sort_unstable();
        v.into_iter().map(|(_, i)| i).collect()
    }

    /// Milieu des joueurs locaux visibles (coop), sinon la position du joueur.
    pub fn players_center(&self) -> Option<Vec3> {
        let idx = self.player_indices();
        if idx.len() < 2 {
            return self.player_position();
        }
        let sum: Vec3 = idx
            .iter()
            .map(|&i| self.scene.objects[i].transform.position)
            .sum();
        Some(sum / idx.len() as f32)
    }

    /// Position du « joueur » : cf. `player_object`. `pub` depuis le pont
    /// de pilotage (`crate::pilot`, verbe `player`).
    pub fn player_position(&self) -> Option<Vec3> {
        self.player_object().map(|o| o.transform.position)
    }

    /// Altitude du sol (collider physique le plus haut) à la verticale de
    /// `(x, z)`, par un rayon lancé depuis 200 m au-dessus — pose le sol de la
    /// pièce VR sur le terrain (`xr::rig`, phase 1 de la roadmap VR). `None` hors
    /// Play (pas de monde physique) ou sans rien sous le point.
    pub fn ground_height_at(&self, x: f32, z: f32) -> Option<f32> {
        let physics = self.physics.as_ref()?;
        physics
            .raycast(Vec3::new(x, 200.0, z), Vec3::NEG_Y, 400.0, u32::MAX)
            .map(|hit| hit.point.y)
    }

    /// Durées (ms) scripts Lua / physique rapier3d du dernier pas fixe
    /// (`sim_step`) — diagnostic pour les bancs d'essai headless
    /// (`examples/bench_sim_riviere.rs`), sans exposer `PerfState` en entier.
    pub fn sim_perf_ms(&self) -> (f32, f32) {
        (self.perf.sim_scripts_ms, self.perf.sim_physics_ms)
    }

    /// Allié vivant que la caméra suit quand on est vaincu en ligne
    /// (roadmap post-audit UX 2026-09-04, 5.6) : `(nom, position)`, choisi par
    /// `spectate_cursor` dans la liste des fantômes réseau encore en vie,
    /// triée par nom pour rester stable d'un snapshot à l'autre. `None` hors
    /// défaite ou sans allié vivant — la caméra reste alors sur le joueur.
    pub fn spectate_target(&self) -> Option<(String, Vec3)> {
        if !self.is_locally_defeated() {
            return None;
        }
        let mut alive: Vec<(&String, usize)> = self
            .net_conn
            .remote_players
            .values()
            .filter(|rp| rp.health.is_none_or(|h| h > 0.0))
            .map(|rp| (&rp.name, rp.scene_index))
            .collect();
        if alive.is_empty() {
            return None;
        }
        alive.sort_by(|a, b| a.0.cmp(b.0));
        let (name, idx) = alive[self.spectate_cursor % alive.len()];
        let pos = self.scene.objects.get(idx)?.transform.position;
        Some((name.clone(), pos))
    }

    /// Passe à l'allié suivant (touche de saut quand on est vaincu).
    pub fn cycle_spectate(&mut self) {
        self.spectate_cursor = self.spectate_cursor.wrapping_add(1);
    }

    /// Point que la caméra de suivi vise : l'allié spectaté si vaincu, sinon
    /// le joueur.
    pub fn camera_focus_position(&self) -> Option<Vec3> {
        if let Some((_, p)) = self.spectate_target() {
            return Some(p);
        }
        // Vaincu sans allié vivant (roadmap post-audit UX v2 2026-09-04,
        // 1.9) : la caméra reste où elle est plutôt que de sauter sur notre
        // corps masqué — le serveur relance une manche sous peu.
        if self.is_locally_defeated() {
            return None;
        }
        self.players_center()
    }

    /// État live du cycle de vie du toucher pour un objet (touch_started,
    /// touching, touch_ended) — pour les indicateurs de l'Inspecteur, en
    /// Play/Pause, à côté de « Tactile (cliquable) ». Cf. `picking::handle_input`
    /// pour ce qui pose ces trois champs.
    pub fn touch_state_of(&self, idx: usize) -> (bool, bool, bool) {
        (
            self.touch.touch_started_obj == Some(idx),
            self.touch.touched_obj == Some(idx),
            self.touch.touch_ended_obj == Some(idx),
        )
    }

    /// Données pour la mini-carte (overlay HUD/éditeur) : positions (x, z, plan
    /// horizontal — la hauteur n'y a pas sa place) du joueur local, des joueurs
    /// réseau et des créatures, plus les bornes du monde à cadrer. Recalculé
    /// chaque frame (peu d'objets en jeu, coût négligeable) plutôt que mis en
    /// cache : la position des joueurs/créatures change en continu.
    pub fn minimap_data(&self) -> MinimapData {
        let player = self
            .player_index()
            .and_then(|i| self.scene.objects.get(i))
            .map(|o| (o.transform.position.x, o.transform.position.z));
        let allies = self
            .net_conn
            .remote_players
            .values()
            .filter_map(|rp| {
                self.scene
                    .objects
                    .get(rp.scene_index)
                    .map(|o| MinimapPoint {
                        x: o.transform.position.x,
                        z: o.transform.position.z,
                        label: rp.name.clone(),
                    })
            })
            .collect();
        // `active_wave` (demande utilisateur : « où sont les monstres de la
        // vague qui attaque ? ») — même filtre que `wave_hud`
        // (`o.combat.wave == self.wave`), pour désigner sur la carte les
        // ennemis de la manche en cours, distincts des créatures hors manche
        // (`combat.wave == 0` ou wave désactivé, `self.wave == 0`).
        let current_wave = self.wave;
        let creatures = self
            .scene
            .objects
            .iter()
            .filter(|o| o.visible && o.ai_chaser.is_some())
            .map(|o| MinimapCreature {
                x: o.transform.position.x,
                z: o.transform.position.z,
                active_wave: current_wave != 0
                    && o.combat.as_ref().is_some_and(|c| c.wave == current_wave),
            })
            .collect();
        // Bornes du monde : le sol conventionnel « Sol » (cf. assets/*.json), sa
        // `transform.scale` encodant un demi-extent horizontal — à défaut,
        // englobante de tous les objets, avec un repli fixe si la scène est vide.
        // Calculées avant `decor` ci-dessous : `thin_decor` a besoin de ces
        // bornes pour caler sa grille de dédoublonnage.
        let bounds = self
            .scene
            .objects
            .iter()
            .find(|o| o.name == "Sol")
            .map(|o| {
                let p = o.transform.position;
                let s = o.transform.scale;
                (p.x - s.x, p.z - s.z, p.x + s.x, p.z + s.z)
            })
            .unwrap_or_else(|| {
                let mut min_x = f32::MAX;
                let mut min_z = f32::MAX;
                let mut max_x = f32::MIN;
                let mut max_z = f32::MIN;
                for o in &self.scene.objects {
                    let p = o.transform.position;
                    min_x = min_x.min(p.x);
                    max_x = max_x.max(p.x);
                    min_z = min_z.min(p.z);
                    max_z = max_z.max(p.z);
                }
                if min_x > max_x {
                    (-50.0, -50.0, 50.0, 50.0)
                } else {
                    (min_x, min_z, max_x, max_z)
                }
            });
        // Décor repérable (eau, bâtiments, murs/remparts, forêt) : demande
        // utilisateur (« repères pour comprendre » la carte) — sans ça, la
        // mini-carte n'affiche que des points flottants sans contexte de
        // terrain. Exclut joueur/créatures/sol (déjà couverts ci-dessus/
        // ci-dessous) et tout objet dont `classify_decor` ne reconnaît pas le
        // nom/l'asset (la grande majorité du décor scatter, herbe/rochers
        // isolés — resterait un bruit visuel non catégorisable). `thin_decor`
        // dédoublonne ensuite (une forêt de centaines d'arbres ou une rive de
        // dizaines de tuiles d'eau produirait sinon un nuage de points
        // illisible, constaté en jeu).
        let raw_decor: Vec<MinimapDecor> = self
            .scene
            .objects
            .iter()
            .filter(|o| o.visible && o.ai_chaser.is_none() && o.name != "Sol")
            .filter_map(|o| {
                let asset_path = match o.mesh {
                    MeshKind::Imported(i) => self
                        .scene
                        .imported
                        .get(i as usize)
                        .map(|m| m.path.as_str())
                        .unwrap_or(""),
                    _ => "",
                };
                classify_decor(&o.name, asset_path).map(|kind| MinimapDecor {
                    x: o.transform.position.x,
                    z: o.transform.position.z,
                    kind,
                })
            })
            .collect();
        let span = (bounds.2 - bounds.0).max(bounds.3 - bounds.1).max(1.0);
        let decor_cell = (span / 24.0).max(1.0);
        let decor = thin_decor(raw_decor, bounds, decor_cell);
        MinimapData {
            player,
            allies,
            creatures,
            decor,
            decor_cell,
            bounds,
        }
    }

    /// Position monde de l'allié réseau à terre (vie <= 0, même seuil que
    /// `is_online_client`/`PlayerDown`) le plus proche du joueur local — pour
    /// le marqueur de direction hors-écran de `ally_down_banner` (Phase L
    /// Sprint 2, `sprint2audijeu0718.md`). `None` si aucun joueur local
    /// positionné ou aucun allié à terre : dans ce cas l'appelant n'affiche
    /// que la bannière texte, comme avant ce sprint.
    pub fn nearest_downed_ally_position(&self) -> Option<Vec3> {
        let player_pos = self.player_position()?;
        self.net_conn
            .remote_players
            .values()
            .filter(|rp| rp.health.is_some_and(|h| h <= 0.0))
            .filter_map(|rp| self.scene.objects.get(rp.scene_index))
            .map(|o| o.transform.position)
            .min_by(|a, b| {
                a.distance_squared(player_pos)
                    .total_cmp(&b.distance_squared(player_pos))
            })
    }
}

mod minimap;
pub use minimap::*;

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// Chemin du fichier de scène, dans le dossier personnel (cwd vaut "/" en mode .app).
fn scene_path() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    format!("{home}/motor3derust_scene.json")
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
