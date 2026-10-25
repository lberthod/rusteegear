//! Audio simple via kira : décodage en thread de fond + cache pour éviter tout lag.
//!
//! wasm32 (Sprint 115) : `kira` supporte nativement ce target (backend `cpal`
//! "wasm-bindgen", Web Audio sous le capot) — la quasi-totalité de ce module est
//! donc partagée entre plateformes sans `#[cfg]`. Deux exceptions structurelles,
//! pas de simple différence de comportement :
//! - **Musique en flux** (`play_music_streaming_gain`) : `kira::sound::streaming`
//!   s'exclut lui-même de `wasm32-unknown-unknown` (ouvre un vrai descripteur de
//!   fichier, absent du navigateur) — stub côté web, cf. sa doc plus bas.
//! - **Décodage en fond d'un chemin hors asset connu** (`play_gain`, branche
//!   `std::thread::spawn`) : pas de threads OS sur `wasm32-unknown-unknown` sans
//!   configuration spécifique (workers + atomics, hors scope) ; de toute façon pas
//!   de système de fichiers réel pour `StaticSoundData::from_file` sur le web —
//!   remplacé par un simple message d'erreur, cf. `play_gain`.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use glam::Vec3;
use kira::effect::compressor::CompressorBuilder;
use kira::effect::eq_filter::{EqFilterBuilder, EqFilterKind};
use kira::effect::reverb::{ReverbBuilder, ReverbHandle};
use kira::sound::static_sound::{StaticSoundData, StaticSoundHandle};
use kira::track::{TrackBuilder, TrackHandle};
use kira::{AudioManager, AudioManagerSettings, Decibels, DefaultBackend, Mix, Tween};

use crate::time_compat::Instant;

#[cfg(not(target_arch = "wasm32"))]
use kira::Panning;
#[cfg(not(target_arch = "wasm32"))]
use kira::sound::FromFileError;
#[cfg(not(target_arch = "wasm32"))]
use kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle};

/// Ducking (Sprint 121) : quand un SFX joue, la musique tombe à `DUCK_GAIN_FACTOR`
/// de son volume réglé, reste basse `DUCK_HOLD`, puis remonte sur
/// `DUCK_RELEASE_DURATION`. Attaque courte (`DUCK_ATTACK_DURATION`) — le ducking
/// doit se sentir immédiat, contrairement à la remontée qui peut être progressive
/// sans gêner (imite un limiteur/sidechain classique : creuse vite, relâche doucement).
const DUCK_GAIN_FACTOR: f32 = 0.35;
const DUCK_HOLD: Duration = Duration::from_millis(180);
const DUCK_ATTACK_DURATION: Duration = Duration::from_millis(60);
const DUCK_RELEASE_DURATION: Duration = Duration::from_millis(450);

/// Pic cible après normalisation (Sprint 126), en amplitude linéaire — 0,9 laisse
/// une petite marge (~-0,9 dB) sous 1,0 (écrêtage numérique) pour absorber
/// l'arrondi de la multiplication par le gain calculé, sans viser le plein 0 dB.
const NORMALIZE_TARGET_PEAK: f32 = 0.9;
/// Bornes du gain de normalisation appliqué (Sprint 126) : au-delà, le calcul
/// traduit plus une erreur (silence quasi total → gain énorme) qu'une correction
/// de niveau légitime — un clip vraiment silencieux reste silencieux plutôt que
/// d'être amplifié jusqu'au bruit de fond.
const NORMALIZE_GAIN_MIN: f32 = 0.1;
const NORMALIZE_GAIN_MAX: f32 = 4.0;

/// Calcule le multiplicateur de gain à appliquer à `bytes` (fichier audio complet,
/// WAV/OGG/FLAC/MP3 — tout ce que `kira`/`symphonia` savent décoder) pour amener
/// son pic d'amplitude à `NORMALIZE_TARGET_PEAK` (Sprint 126, import audio) —
/// mesure le **pic**, pas le RMS/LUFS : plus simple à calculer sans dépendance
/// supplémentaire, et suffisant pour éviter qu'un clip nettement plus fort/faible
/// que les autres ne détonne dans le mixage (l'objectif ici, pas un mastering
/// broadcast). `1.0` (inchangé) si le décodage échoue ou si le clip est déjà
/// silencieux (pic quasi nul — un gain calculé dessus n'aurait aucun sens).
/// Fonction pure, testable sans `AudioManager` — même esprit que `gain_to_db`.
pub fn normalize_gain(bytes: &[u8]) -> f32 {
    let Ok(data) = StaticSoundData::from_cursor(std::io::Cursor::new(bytes.to_vec())) else {
        return 1.0;
    };
    let peak = data
        .frames
        .iter()
        .fold(0.0_f32, |acc, f| acc.max(f.left.abs()).max(f.right.abs()));
    if peak <= 0.001 {
        return 1.0;
    }
    (NORMALIZE_TARGET_PEAK / peak).clamp(NORMALIZE_GAIN_MIN, NORMALIZE_GAIN_MAX)
}

/// Convertit un gain linéaire (0..1) en décibels (kira). 0 → quasi-silence.
fn gain_to_db(gain: f32) -> f32 {
    if gain <= 0.001 {
        -60.0
    } else {
        20.0 * gain.log10()
    }
}

/// Gain et panoramique d'une source spatialisée pour un écouteur (position,
/// regard) : atténuation linéaire jusqu'au silence à 20 m (même loi qu'avant,
/// cf. `AppState::advance_play`), panoramique selon `camera_panning`.
pub fn spatial_mix(listener: (Vec3, Vec3), source: Vec3, base_gain: f32) -> (f32, f32) {
    let (pos, forward) = listener;
    let dist = (source - pos).length();
    let gain = (1.0 - dist / 20.0).clamp(0.0, 1.0) * base_gain;
    (gain, camera_panning(pos, pos + forward, source))
}

/// Panning stéréo (-1 = gauche, 0 = centre, 1 = droite) d'une source vue
/// depuis la caméra (Sprint 104) : projette le vecteur caméra→source sur
/// l'axe « droite » de la caméra (dérivé de son couple œil/cible, pas du
/// yaw brut — évite toute hypothèse de signe sur la convention de rotation).
/// Fonction pure, testable sans `AudioManager` — même esprit que `gain_to_db`.
pub fn camera_panning(eye: Vec3, target: Vec3, source: Vec3) -> f32 {
    let forward = target - eye;
    let Some(forward) = forward.try_normalize() else {
        return 0.0;
    };
    let right = forward.cross(Vec3::Y);
    let Some(right) = right.try_normalize() else {
        return 0.0;
    };
    let Some(to_source) = (source - eye).try_normalize() else {
        return 0.0;
    };
    to_source.dot(right).clamp(-1.0, 1.0)
}

/// Piste kira de destination d'un son (Sprint 104) : sépare musique/ambiance
/// (fichiers réels, potentiellement longs) des effets sonores synthétisés
/// (`sfx.rs`), pour un réglage de volume indépendant des deux (cf.
/// `Audio::set_music_volume`/`set_sfx_volume`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Track {
    Music,
    Sfx,
}

/// Handles des sons **en flux** en cours de lecture — `Vec` côté natif, absent
/// côté web (cf. la doc de `play_music_streaming_gain`). Un alias plutôt qu'un
/// deuxième `struct Audio` complet : c'est le seul champ dont le *type* diffère
/// entre les deux cibles, tout le reste du code est partagé tel quel.
#[cfg(not(target_arch = "wasm32"))]
type StreamingHandles = Vec<StreamingSoundHandle<FromFileError>>;
#[cfg(target_arch = "wasm32")]
type StreamingHandles = ();

pub struct Audio {
    /// Jamais relu après `new()` (tout passe désormais par `music_track`/
    /// `sfx_track`, Sprint 104) mais doit rester en vie : kira arrête la
    /// sortie audio dès que `AudioManager` est droppé.
    #[allow(dead_code)]
    manager: Option<AudioManager>,
    /// Piste musique/ambiance, layer A (fichiers réels, `play`/`play_gain`/
    /// `play_music_streaming_gain`) — `None` si `manager` est `None`.
    music_track: Option<TrackHandle>,
    /// Piste musique, layer B (Sprint 121, musique adaptative) : deuxième piste
    /// jouée en parallèle de `music_track`, mélangée via `set_music_layer_mix`
    /// plutôt que de couper un morceau pour lancer l'autre — un crossfade continu
    /// entre deux ambiances (calme/combat, par ex.) au lieu d'une coupure nette.
    music_track_b: Option<TrackHandle>,
    /// Piste effets sonores (`play_bytes`, sons synthétisés de `sfx.rs`) —
    /// porte aussi le limiteur/EQ/réverbération du bus SFX (Sprint 121).
    sfx_track: Option<TrackHandle>,
    /// Contrôle de la réverbération du bus SFX (Sprint 121) : `mix` tweené par
    /// `set_reverb_mix`, typiquement piloté par une zone `trigger` scriptée
    /// (`reverb(mix)`, cf. `app::scripting`). `None` si `manager`/`sfx_track`
    /// sont indisponibles.
    reverb: Option<ReverbHandle>,
    /// Volume musique (0..1) tel que réglé par l'utilisateur (`set_music_volume`,
    /// persisté dans `Settings::music_volume`) — **avant** ducking. Le ducking
    /// (cf. `duck`/`update`) tweene `music_track`/`music_track_b` en dessous de
    /// cette valeur temporairement, puis y revient : sans la garder à part, un
    /// « retour » de ducking écraserait un réglage utilisateur fait entre-temps
    /// avec l'ancienne valeur.
    music_volume: f32,
    /// Volume SFX (0..1) réglé par l'utilisateur (`set_sfx_volume`), gardé à
    /// part pour le rétablir après un `set_muted(false)` (roadmap post-audit UX
    /// v2 2026-09-04, 5.5).
    sfx_volume: f32,
    /// Son coupé (`set_muted`, persisté dans `Settings::muted`) : les pistes
    /// musique et SFX sont à 0 quel que soit le réglage, qui reste mémorisé.
    muted: bool,
    /// Mélange (0=layer A, 1=layer B) entre `music_track`/`music_track_b`
    /// (Sprint 121) — combiné avec `music_volume` et l'atténuation de ducking à
    /// chaque tween plutôt que reconstruit depuis zéro, pour ne perdre aucun des
    /// trois effets en composant les volumes.
    music_layer_mix: f32,
    /// Instant auquel le ducking en cours doit relâcher (revenir à
    /// `music_volume`) — `None` si aucun ducking actif. Vérifié à chaque
    /// `update()`, comme `pending`/`rx` (même schéma : rien de bloquant, un
    /// simple sondage par frame).
    duck_release_at: Option<Instant>,
    playing: Vec<StaticSoundHandle>,
    /// Voix **en boucle** pilotées en continu (moteur d'une voiture, crissement de pneus…),
    /// par nom : hauteur (`playback_rate`) et volume changent à chaque frame.
    loops: HashMap<String, StaticSoundHandle>,
    /// Sons **en flux** en cours de lecture (Sprint 104, `StreamingSoundData`) :
    /// type de handle distinct de `StaticSoundHandle`, pas de décodage complet
    /// en mémoire — évite le pic mémoire d'une musique longue entièrement
    /// décodée à l'avance. Absent sur wasm32, cf. `StreamingHandles`.
    streaming_playing: StreamingHandles,
    /// Sons **spatialisés** en flux (`play_spatial_streaming`) : indice dans
    /// `streaming_playing`, position de la source, gain de base — re-mixés à
    /// chaque image par `update_listener` (l'écouteur bouge : caméra de jeu, ou
    /// tête du joueur en VR). Avant, la spatialisation était figée au lancement.
    spatial: Vec<(usize, Vec3, f32)>,
    /// Sons déjà décodés (réutilisés sans re-décoder).
    cache: HashMap<String, StaticSoundData>,
    /// Chemins demandés mais pas encore décodés (avec leur gain), à jouer dès l'arrivée.
    pending: HashMap<String, f32>,
    tx: Sender<(String, StaticSoundData)>,
    rx: Receiver<(String, StaticSoundData)>,
}

impl Audio {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let mut manager = match AudioManager::<DefaultBackend>::new(AudioManagerSettings::default())
        {
            Ok(m) => Some(m),
            Err(e) => {
                log::warn!("Audio indisponible : {e}");
                None
            }
        };
        // Deux pistes séparées (Sprint 104) : volume musique/SFX réglable
        // indépendamment (cf. `set_music_volume`/`set_sfx_volume`), sans quoi
        // tout passait par l'unique piste principale de kira. `add_sub_track`
        // n'échoue qu'en cas de limite de ressources atteinte (quelques
        // pistes sur des dizaines de milliers de possibles) — improbable ici,
        // mais on reste tolérant (`None` = repli silencieux sur l'absence
        // d'atténuation par piste, comme `manager` lui-même).
        let music_track = manager
            .as_mut()
            .and_then(|m| m.add_sub_track(TrackBuilder::new()).ok());
        let music_track_b = manager
            .as_mut()
            .and_then(|m| m.add_sub_track(TrackBuilder::new()).ok());
        // Bus SFX (Sprint 121) : EQ (retire le rumble grave qui donne un mixage
        // boueux quand plusieurs effets s'accumulent) → compresseur en limiteur
        // (ratio élevé, évite l'écrêtage quand beaucoup de sons se superposent,
        // ex. plusieurs impacts la même frame) → réverbération (sèche par défaut,
        // `mix` piloté à la volée par `set_reverb_mix`/le script `reverb()` d'une
        // zone). Ordre du chaînage : nettoyer (EQ) avant de compresser évite que
        // le grave inutile ne déclenche le limiteur pour rien ; la réverbération
        // en dernier traite le signal déjà nettoyé/compressé.
        let mut sfx_builder = TrackBuilder::new();
        sfx_builder.add_effect(EqFilterBuilder::new(
            EqFilterKind::LowShelf,
            150.0,
            Decibels(-6.0),
            0.7,
        ));
        sfx_builder.add_effect(
            CompressorBuilder::new()
                .threshold(-6.0)
                .ratio(10.0)
                .attack_duration(Duration::from_millis(5))
                .release_duration(Duration::from_millis(80)),
        );
        let reverb_handle = sfx_builder.add_effect(
            ReverbBuilder::new()
                .feedback(0.6)
                .damping(0.5)
                .mix(Mix::DRY),
        );
        let sfx_track = manager
            .as_mut()
            .and_then(|m| m.add_sub_track(sfx_builder).ok());
        let reverb = sfx_track.as_ref().map(|_| reverb_handle);
        Audio {
            manager,
            music_track,
            music_track_b,
            sfx_track,
            reverb,
            music_volume: 1.0,
            sfx_volume: 1.0,
            muted: false,
            music_layer_mix: 0.0,
            duck_release_at: None,
            playing: Vec::new(),
            loops: HashMap::new(),
            streaming_playing: StreamingHandles::default(),
            spatial: Vec::new(),
            cache: HashMap::new(),
            pending: HashMap::new(),
            tx,
            rx,
        }
    }

    /// Joue un fichier à plein volume.
    pub fn play(&mut self, path: &str) {
        self.play_gain(path, 1.0);
    }

    /// Joue un fichier avec un gain (0..1) — utilisé pour l'atténuation spatiale.
    /// Instantané si en cache, sinon décodage en fond puis lecture à l'arrivée
    /// (desktop/mobile uniquement, cf. plus bas — sur le web, un asset se résout
    /// toujours via le chemin `is_known_scheme` juste au-dessus).
    pub fn play_gain(&mut self, path: &str, gain: f32) {
        if let Some(data) = self.cache.get(path).cloned() {
            self.start(data, gain);
            return;
        }
        // Asset embarqué/projet : décodage immédiat depuis la mémoire.
        if crate::assets::is_known_scheme(path) {
            match crate::assets::read_bytes(path) {
                Some(bytes) => match StaticSoundData::from_cursor(std::io::Cursor::new(bytes)) {
                    Ok(data) => {
                        self.cache.insert(path.to_string(), data.clone());
                        self.start(data, gain);
                    }
                    Err(e) => log::error!("Son '{path}' illisible : {e}"),
                },
                None => log::error!("Son introuvable : {path}"),
            }
            return;
        }
        // Chemin de fichier arbitraire (hors asset connu) : décodage en fond sur
        // desktop/mobile. Sur le web, il n'existe ni système de fichiers réel ni
        // thread OS accessible sans configuration spéciale (workers + atomics,
        // hors scope) — ce chemin n'est de toute façon jamais emprunté en pratique
        // par le player exporté (tous ses sons sont des assets embarqués).
        #[cfg(not(target_arch = "wasm32"))]
        if !self.pending.contains_key(path) {
            self.pending.insert(path.to_string(), gain);
            let tx = self.tx.clone();
            let p = path.to_string();
            std::thread::spawn(move || match StaticSoundData::from_file(&p) {
                Ok(data) => {
                    let _ = tx.send((p, data));
                }
                Err(e) => log::error!("Chargement audio '{p}' échoué : {e}"),
            });
        }
        #[cfg(target_arch = "wasm32")]
        log::error!(
            "Son '{path}' introuvable (pas un asset embarqué connu, pas de fichiers sur le web)"
        );
    }

    /// Joue un fichier de musique/ambiance **en flux** (Sprint 104,
    /// `StreamingSoundData`) plutôt que décodé en une fois en mémoire — cf.
    /// livrable « musique longue sans pic mémoire ». `panning` (-1..1, cf.
    /// `camera_panning`) positionne la source dans le champ stéréo. Pas de
    /// cache ni de décodage en fond ici : construire un `StreamingSoundData`
    /// n'ouvre qu'un décodeur (lecture de l'en-tête), pas un décodage complet
    /// — contrairement à `StaticSoundData::from_file`, l'appel reste léger et
    /// synchrone. Pas de réutilisation en cache possible non plus (un flux
    /// porte un état de lecture, pas `Clone`) — sans conséquence : une
    /// musique/ambiance de scène (`AudioSource`) se déclenche une fois à
    /// l'entrée en Play, jamais rejouée depuis un cache.
    /// Joue un son de scène **spatialisé** en flux (`AudioSource::spatial`) :
    /// gain selon la distance et panoramique selon l'écouteur, tenus à jour à
    /// chaque image par `update_listener`. `listener` = (position, regard).
    pub fn play_spatial_streaming(
        &mut self,
        path: &str,
        base_gain: f32,
        source: Vec3,
        listener: (Vec3, Vec3),
    ) {
        let (gain, panning) = spatial_mix(listener, source, base_gain);
        #[cfg(not(target_arch = "wasm32"))]
        let before = self.streaming_playing.len();
        self.play_music_streaming_gain(path, gain, panning);
        #[cfg(not(target_arch = "wasm32"))]
        if self.streaming_playing.len() > before {
            self.spatial
                .push((self.streaming_playing.len() - 1, source, base_gain));
        }
    }

    /// Re-spatialise les sons de scène depuis l'écouteur de l'image : caméra
    /// de jeu, ou tête du joueur en VR (roadmap VR, phase 6). `listener` =
    /// (position, direction du regard). Transition courte : pas de clic.
    pub fn update_listener(&mut self, listener: (Vec3, Vec3)) {
        #[cfg(not(target_arch = "wasm32"))]
        for &(i, source, base) in &self.spatial {
            let Some(handle) = self.streaming_playing.get_mut(i) else {
                continue;
            };
            let (gain, panning) = spatial_mix(listener, source, base);
            let tween = Tween {
                duration: Duration::from_millis(60),
                ..Default::default()
            };
            handle.set_volume(Decibels(gain_to_db(gain)), tween);
            handle.set_panning(Panning(panning.clamp(-1.0, 1.0)), tween);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = listener;
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn play_music_streaming_gain(&mut self, path: &str, gain: f32, panning: f32) {
        let Some(track) = self.music_track.as_mut() else {
            return;
        };
        let panning = Panning(panning.clamp(-1.0, 1.0));
        let volume = Decibels(gain_to_db(gain));
        let data = if crate::assets::is_known_scheme(path) {
            match crate::assets::read_bytes(path) {
                Some(bytes) => StreamingSoundData::from_cursor(std::io::Cursor::new(bytes))
                    .map(|d| d.volume(volume).panning(panning)),
                None => {
                    log::error!("Son introuvable : {path}");
                    return;
                }
            }
        } else {
            StreamingSoundData::from_file(path).map(|d| d.volume(volume).panning(panning))
        };
        match data {
            Ok(data) => match track.play(data) {
                Ok(handle) => self.streaming_playing.push(handle),
                Err(e) => log::error!("Lecture audio (flux) échouée : {e}"),
            },
            Err(e) => log::error!("Son (flux) '{path}' illisible : {e}"),
        }
    }

    /// wasm32 : `kira::sound::streaming` n'existe pas pour ce target (ouvre un
    /// vrai descripteur de fichier, cf. la doc en tête de module) — musique/
    /// ambiance en flux indisponible sur le web pour l'instant. Un objet
    /// `AudioSource` de scène qui en dépend reste silencieux plutôt que de faire
    /// planter la compilation ; ré-implémentable plus tard en `StaticSoundData`
    /// chargée entière (accepter le pic mémoire) si le besoin se confirme.
    #[cfg(target_arch = "wasm32")]
    pub fn play_music_streaming_gain(&mut self, path: &str, _gain: f32, _panning: f32) {
        log::warn!("Musique/ambiance en flux indisponible sur le web : {path}");
    }

    /// Joue un son **généré en mémoire** (WAV synthétisé), mis en cache sous `key`.
    /// Sert aux effets sonores du jeu (ramassage, saut, victoire, défaite).
    /// `gain`/`playback_rate` (Sprint 108, randomisation) s'appliquent à la
    /// **lecture**, pas au contenu mis en cache : `bytes` n'est décodé qu'au
    /// premier appel pour une `key` donnée (cf. le cache ci-dessous) — faire
    /// varier le contenu resynthétisé à chaque appel n'aurait donc aucun
    /// effet après le premier ; varier gain/débit de lecture, si.
    /// `playback_rate` (1.0 = normal) modifie aussi la hauteur perçue du
    /// son, technique standard pour un effet procédural bon marché.
    pub fn play_bytes(&mut self, key: &str, bytes: &[u8], gain: f32, playback_rate: f32) {
        let data = if let Some(cached) = self.cache.get(key).cloned() {
            cached
        } else {
            match StaticSoundData::from_cursor(std::io::Cursor::new(bytes.to_vec())) {
                Ok(data) => {
                    self.cache.insert(key.to_string(), data.clone());
                    data
                }
                Err(e) => {
                    log::error!("SFX '{key}' illisible : {e}");
                    return;
                }
            }
        };
        let data = data.playback_rate(playback_rate as f64);
        self.start_on(data, gain, Track::Sfx);
        self.duck();
    }

    /// Un son est-il déjà en cache sous `key` ? Permet à un appelant dont la
    /// synthèse est coûteuse (`sfx::play_tube`) de ne générer le WAV qu'au
    /// premier appel — `play_bytes` ignore de toute façon `bytes` ensuite.
    pub fn is_cached(&self, key: &str) -> bool {
        self.cache.contains_key(key)
    }

    /// Voix en boucle pilotée (moteur, pneus…) : la première fois, décode `wav` (WAV complet,
    /// bouclé sur toute sa durée) et la lance ; ensuite, ajuste seulement sa hauteur
    /// (`rate`, 1.0 = normale) et son volume (`gain`, 0..1) avec un lissage de ~50 ms. À appeler
    /// à chaque frame tant que la voix doit exister ; `loop_voice_stop` la coupe.
    pub fn loop_voice(&mut self, name: &str, wav: &[u8], rate: f32, gain: f32) {
        let tween = Tween {
            duration: Duration::from_millis(50),
            ..Default::default()
        };
        if let Some(handle) = self.loops.get_mut(name) {
            handle.set_playback_rate(rate.max(0.05) as f64, tween);
            handle.set_volume(Decibels(gain_to_db(gain)), tween);
            return;
        }
        let key = format!("loop:{name}");
        let data = if let Some(cached) = self.cache.get(&key).cloned() {
            cached
        } else {
            match StaticSoundData::from_cursor(std::io::Cursor::new(wav.to_vec())) {
                Ok(data) => {
                    let data = data.loop_region(..);
                    self.cache.insert(key, data.clone());
                    data
                }
                Err(e) => {
                    log::error!("Voix '{name}' illisible : {e}");
                    return;
                }
            }
        };
        let data = data
            .playback_rate(rate.max(0.05) as f64)
            .volume(Decibels(gain_to_db(gain)));
        if let Some(track) = self.sfx_track.as_mut() {
            match track.play(data) {
                Ok(handle) => {
                    self.loops.insert(name.to_string(), handle);
                }
                Err(e) => log::error!("Voix '{name}' : lecture échouée : {e}"),
            }
        }
    }

    /// Coupe une voix en boucle (sans effet si elle n'existe pas).
    pub fn loop_voice_stop(&mut self, name: &str) {
        if let Some(mut handle) = self.loops.remove(name) {
            handle.stop(Tween::default());
        }
    }

    /// À appeler chaque frame : récupère les sons décodés et joue ceux en attente,
    /// et relâche le ducking en cours si son délai (`DUCK_HOLD`) est écoulé.
    pub fn update(&mut self) {
        while let Ok((path, data)) = self.rx.try_recv() {
            self.cache.insert(path.clone(), data.clone());
            if let Some(gain) = self.pending.remove(&path) {
                self.start(data, gain);
            }
        }
        if self.duck_release_at.is_some_and(|at| Instant::now() >= at) {
            self.duck_release_at = None;
            self.apply_music_volumes(Tween {
                duration: DUCK_RELEASE_DURATION,
                ..Default::default()
            });
        }
    }

    /// Baisse temporairement le volume musique (Sprint 121, ducking) : chaque
    /// effet sonore « pousse » l'échéance de relâchement de `DUCK_HOLD` — des SFX
    /// rapprochés (rafale de tirs, pas de course) gardent donc la musique baissée
    /// en continu au lieu d'un ducking qui hoquette entre chaque son, et elle ne
    /// remonte qu'une fois le dernier son de la salve passé.
    fn duck(&mut self) {
        self.duck_release_at = Some(Instant::now() + DUCK_HOLD);
        self.apply_music_volumes(Tween {
            duration: DUCK_ATTACK_DURATION,
            ..Default::default()
        });
    }

    /// Recalcule et applique en une fois le volume des deux layers musique à
    /// partir de `music_volume` (réglage utilisateur), `music_layer_mix`
    /// (crossfade A/B) et l'atténuation de ducking courante (`duck_factor`, 1.0 =
    /// pas de ducking) — un seul point d'application plutôt que dupliqué dans
    /// `duck`/`update`/`set_music_volume`/`set_music_layer_mix`, qui composent
    /// tous les mêmes trois grandeurs.
    fn apply_music_volumes(&mut self, tween: Tween) {
        let duck_factor = if self.duck_release_at.is_some() {
            DUCK_GAIN_FACTOR
        } else {
            1.0
        };
        let base = if self.muted {
            0.0
        } else {
            self.music_volume * duck_factor
        };
        if let Some(track) = self.music_track.as_mut() {
            let gain = base * (1.0 - self.music_layer_mix);
            track.set_volume(Decibels(gain_to_db(gain)), tween);
        }
        if let Some(track) = self.music_track_b.as_mut() {
            let gain = base * self.music_layer_mix;
            track.set_volume(Decibels(gain_to_db(gain)), tween);
        }
    }

    /// Piste musique — utilisé par `play`/`play_gain`/`update` (fichiers réels).
    fn start(&mut self, data: StaticSoundData, gain: f32) {
        self.start_on(data, gain, Track::Music);
    }

    fn start_on(&mut self, data: StaticSoundData, gain: f32, track: Track) {
        let handle = match track {
            Track::Music => self.music_track.as_mut(),
            Track::Sfx => self.sfx_track.as_mut(),
        };
        if let Some(track) = handle {
            let data = data.volume(Decibels(gain_to_db(gain)));
            match track.play(data) {
                Ok(handle) => self.playing.push(handle),
                Err(e) => log::error!("Lecture audio échouée : {e}"),
            }
        }
    }

    /// Volume (0..1) de la piste musique/ambiance (Sprint 104, persisté dans
    /// `Settings::music_volume`) — s'applique en direct à tous les sons déjà
    /// en cours sur cette piste, sans avoir à les rejouer. Recalculé via
    /// `apply_music_volumes` (Sprint 121) : compose avec le layer B et un
    /// ducking éventuellement en cours plutôt que de les écraser.
    pub fn set_music_volume(&mut self, v: f32) {
        self.music_volume = v.clamp(0.0, 1.0);
        self.apply_music_volumes(Tween::default());
    }

    /// Mélange (0..1) entre les deux layers de musique adaptative (Sprint 121) :
    /// 0 = uniquement le layer A (`play`/`play_gain`/`play_music_streaming_gain`),
    /// 1 = uniquement le layer B (`play_music_layer_b_streaming_gain`). Crossfade
    /// linéaire sur les deux volumes plutôt qu'une coupure nette — les deux
    /// layers doivent déjà être en train de jouer en boucle pour un résultat
    /// sans à-coup (le mélange ne fait varier que le volume, pas la position de
    /// lecture : les deux flux doivent rester synchronisés par construction,
    /// typiquement deux exports du même morceau avec/sans la couche « combat »).
    pub fn set_music_layer_mix(&mut self, t: f32, tween_secs: f32) {
        self.music_layer_mix = t.clamp(0.0, 1.0);
        self.apply_music_volumes(Tween {
            duration: Duration::from_secs_f32(tween_secs.max(0.0)),
            ..Default::default()
        });
    }

    /// Mélange sec/mouillé (0..1) de la réverbération du bus SFX (Sprint 121) —
    /// piloté par une zone `trigger` scriptée (`reverb(mix)`, cf.
    /// `app::scripting`) ou tout autre appelant. No-op si le manager audio ou le
    /// bus SFX sont indisponibles (mêmes réserves que le reste du module).
    pub fn set_reverb_mix(&mut self, mix: f32, tween_secs: f32) {
        if let Some(reverb) = self.reverb.as_mut() {
            reverb.set_mix(
                Mix(mix.clamp(0.0, 1.0)),
                Tween {
                    duration: Duration::from_secs_f32(tween_secs.max(0.0)),
                    ..Default::default()
                },
            );
        }
    }

    /// Layer B de musique adaptative (Sprint 121, `play_music_streaming_gain` /
    /// `set_music_layer_mix`) : même mécanique que le layer A (flux, pas de
    /// décodage complet en mémoire), sur sa propre piste. Absent sur wasm32 pour
    /// la même raison que `play_music_streaming_gain` (cf. sa doc).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn play_music_layer_b_streaming_gain(&mut self, path: &str, panning: f32) {
        let Some(track) = self.music_track_b.as_mut() else {
            return;
        };
        let panning = Panning(panning.clamp(-1.0, 1.0));
        let gain = self.music_volume * self.music_layer_mix;
        let volume = Decibels(gain_to_db(gain));
        let data = if crate::assets::is_known_scheme(path) {
            match crate::assets::read_bytes(path) {
                Some(bytes) => StreamingSoundData::from_cursor(std::io::Cursor::new(bytes))
                    .map(|d| d.volume(volume).panning(panning)),
                None => {
                    log::error!("Son introuvable : {path}");
                    return;
                }
            }
        } else {
            StreamingSoundData::from_file(path).map(|d| d.volume(volume).panning(panning))
        };
        match data {
            Ok(data) => match track.play(data) {
                Ok(handle) => self.streaming_playing.push(handle),
                Err(e) => log::error!("Lecture audio (flux, layer B) échouée : {e}"),
            },
            Err(e) => log::error!("Son (flux, layer B) '{path}' illisible : {e}"),
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn play_music_layer_b_streaming_gain(&mut self, path: &str, _panning: f32) {
        log::warn!("Musique/ambiance en flux (layer B) indisponible sur le web : {path}");
    }

    /// Volume (0..1) de la piste effets sonores (Sprint 104, persisté dans
    /// `Settings::sfx_volume`).
    pub fn set_sfx_volume(&mut self, v: f32) {
        self.sfx_volume = v.clamp(0.0, 1.0);
        self.apply_sfx_volume();
    }

    /// Coupe/rétablit musique et SFX d'un coup (roadmap post-audit UX v2
    /// 2026-09-04, 5.5) sans toucher aux volumes réglés, qui reviennent tels
    /// quels au rétablissement.
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.apply_music_volumes(Tween::default());
        self.apply_sfx_volume();
    }

    /// Son coupé ? (cf. `set_muted`)
    pub fn is_muted(&self) -> bool {
        self.muted
    }

    fn apply_sfx_volume(&mut self) {
        let v = if self.muted { 0.0 } else { self.sfx_volume };
        if let Some(track) = self.sfx_track.as_mut() {
            track.set_volume(Decibels(gain_to_db(v)), Tween::default());
        }
    }

    /// Arrête tous les sons en cours (sortie du mode Play).
    pub fn stop_all(&mut self) {
        for handle in &mut self.playing {
            handle.stop(Tween::default());
        }
        self.playing.clear();
        for (_, mut handle) in self.loops.drain() {
            handle.stop(Tween::default());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            for handle in &mut self.streaming_playing {
                handle.stop(Tween::default());
            }
            self.streaming_playing.clear();
        }
        self.spatial.clear();
        self.pending.clear();
    }
}

impl Default for Audio {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WAV mono PCM16 minimal (en-tête 44 octets, standard) contenant des
    /// échantillons constants à `amplitude` (0..1) — assez pour exercer
    /// `normalize_gain` sans dépendance à un fichier réel sur disque.
    fn wav_bytes_at_amplitude(amplitude: f32) -> Vec<u8> {
        let sample_rate: u32 = 44100;
        let num_samples: u32 = 4410; // 0,1 s
        let sample_i16 = (amplitude.clamp(0.0, 1.0) * i16::MAX as f32) as i16;
        let data_len = num_samples * 2; // 16 bits = 2 octets/échantillon
        let mut buf = Vec::with_capacity(44 + data_len as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_len).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes()); // taille du sous-bloc fmt
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&1u16.to_le_bytes()); // mono
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
        buf.extend_from_slice(&2u16.to_le_bytes()); // block align
        buf.extend_from_slice(&16u16.to_le_bytes()); // bits/échantillon
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_len.to_le_bytes());
        for _ in 0..num_samples {
            buf.extend_from_slice(&sample_i16.to_le_bytes());
        }
        buf
    }

    #[test]
    fn normalize_gain_brings_a_loud_clip_down_towards_the_target_peak() {
        // Pic à pleine échelle (1.0) : le gain calculé doit ramener le pic vers
        // NORMALIZE_TARGET_PEAK (0,9), donc être proche de 0,9 (légèrement en
        // dessous à cause de l'arrondi 16 bits de `wav_bytes_at_amplitude`).
        let bytes = wav_bytes_at_amplitude(1.0);
        let gain = normalize_gain(&bytes);
        assert!(
            (gain - NORMALIZE_TARGET_PEAK).abs() < 0.01,
            "gain={gain}, attendu proche de {NORMALIZE_TARGET_PEAK}"
        );
    }

    #[test]
    fn normalize_gain_brings_a_quiet_clip_up_towards_the_target_peak() {
        // Pic à 0,1 : viser 0,9 demanderait ×9, mais NORMALIZE_GAIN_MAX (×4) borne
        // l'amplification — un clip très faible n'est pas monté jusqu'au bruit de fond.
        let bytes = wav_bytes_at_amplitude(0.1);
        assert_eq!(normalize_gain(&bytes), NORMALIZE_GAIN_MAX);

        // Pic à 0,5 : ×1,8 pour atteindre 0,9, dans les bornes sans être clampé —
        // vérifie que la formule elle-même (pas seulement le clamp) est correcte.
        let bytes = wav_bytes_at_amplitude(0.5);
        let gain = normalize_gain(&bytes);
        assert!(
            (gain - NORMALIZE_TARGET_PEAK / 0.5).abs() < 0.05,
            "gain={gain}, attendu proche de {}",
            NORMALIZE_TARGET_PEAK / 0.5
        );
    }

    #[test]
    fn normalize_gain_leaves_near_silence_and_garbage_unchanged() {
        assert_eq!(
            normalize_gain(&wav_bytes_at_amplitude(0.0)),
            1.0,
            "un clip quasi silencieux ne doit pas être amplifié à l'infini"
        );
        assert_eq!(
            normalize_gain(b"pas un fichier audio valide"),
            1.0,
            "un décodage impossible doit rendre 1.0 (aucun changement), pas paniquer"
        );
    }

    #[test]
    fn camera_panning_is_zero_straight_ahead_and_behind() {
        let eye = Vec3::new(0.0, 0.0, 5.0);
        let target = Vec3::ZERO;
        assert!(
            camera_panning(eye, target, Vec3::ZERO).abs() < 1e-5,
            "une source pile sur la cible (droit devant) doit être centrée"
        );
        assert!(
            camera_panning(eye, target, Vec3::new(0.0, 0.0, 10.0)).abs() < 1e-5,
            "une source pile derrière la caméra, sur le même axe, reste centrée"
        );
    }

    #[test]
    fn camera_panning_is_maxed_to_each_side() {
        // Caméra en (0,0,5) regardant vers l'origine (-Z) : l'axe « droite »
        // pointe vers +X (forward=-Z, right=forward×Y=(-Z)×Y=+X, base directe).
        let eye = Vec3::new(0.0, 0.0, 5.0);
        let target = Vec3::ZERO;
        let right = camera_panning(eye, target, eye + Vec3::new(1.0, 0.0, 0.0));
        // VR (phase 6) : tourner la tête de 90° vers la droite met à gauche une
        // source qui était devant — la tête, pas la caméra, fait l'écouteur.
        let source = eye + Vec3::new(0.0, 0.0, -5.0);
        let (_, facing) = spatial_mix((eye, Vec3::NEG_Z), source, 1.0);
        let (gain, turned) = spatial_mix((eye, Vec3::X), source, 1.0);
        assert!(facing.abs() < 1e-5);
        assert!(
            turned < -0.9,
            "source à gauche après un quart de tour à droite : {turned}"
        );
        assert!((gain - 0.75).abs() < 1e-5, "5 m sur 20 : gain 0,75");
        let left = camera_panning(eye, target, eye + Vec3::new(-1.0, 0.0, 0.0));
        assert!(
            right > 0.9,
            "une source loin sur la droite doit paniquer à droite (right={right})"
        );
        assert!(
            left < -0.9,
            "une source loin sur la gauche doit paniquer à gauche (left={left})"
        );
    }

    #[test]
    fn volume_setters_never_panic_regardless_of_manager_availability() {
        // `AudioManager::new()` peut échouer (pas de matériel audio, CI/
        // sandbox) — `Audio` doit rester utilisable sans jamais paniquer,
        // que le manager (et donc les pistes) existent ou non.
        let mut audio = Audio::new();
        audio.set_music_volume(0.5);
        audio.set_sfx_volume(0.0);
        audio.set_muted(true);
        assert!(audio.is_muted());
        audio.set_muted(false);
        audio.play_music_streaming_gain("chemin/inexistant.mp3", 0.5, 0.0);
        audio.stop_all();
    }

    /// Sprint 121 : les nouvelles surfaces (réverbération, layer B, ducking) ne
    /// doivent jamais paniquer non plus, que l'`AudioManager` soit disponible ou
    /// non — même esprit que le test ci-dessus. `duck()` est exercé indirectement
    /// via `play_bytes` (pas de méthode publique dédiée), et `update()` est
    /// appelé pour couvrir le chemin de relâchement du ducking.
    #[test]
    fn reverb_layer_b_and_ducking_never_panic_regardless_of_manager_availability() {
        let mut audio = Audio::new();
        audio.set_reverb_mix(0.6, 0.5);
        audio.set_music_layer_mix(0.5, 1.0);
        audio.play_music_layer_b_streaming_gain("chemin/inexistant.mp3", 0.0);
        crate::runtime::sfx::play(&mut audio, crate::runtime::sfx::Sfx::Jump);
        audio.update();
        audio.stop_all();
    }

    /// Sans matériel audio (CI/sandbox, `AudioManager::new()` en échec), le
    /// ducking doit rester un pur no-op silencieux : `duck_release_at` ne doit
    /// jamais rester bloqué à `Some` indéfiniment (ce qui gèlerait `update()`
    /// sur une comparaison de temps sans jamais rien appliquer de visible, un
    /// bug plus subtil qu'un panic direct).
    #[test]
    fn duck_release_clears_even_without_an_audio_manager() {
        let mut audio = Audio::new();
        crate::runtime::sfx::play(&mut audio, crate::runtime::sfx::Sfx::Jump);
        assert!(
            audio.duck_release_at.is_some(),
            "un SFX doit programmer un relâchement de ducking, même sans manager"
        );
        // Avance artificiellement l'échéance dans le passé plutôt que d'attendre
        // DUCK_HOLD en vrai — ce test doit rester instantané.
        audio.duck_release_at = Some(Instant::now() - Duration::from_millis(1));
        audio.update();
        assert!(
            audio.duck_release_at.is_none(),
            "update() doit relâcher le ducking une fois l'échéance passée"
        );
    }

    /// Sprint 108 : `play_bytes` accepte un gain/débit de lecture différents
    /// de 1.0 (variation aléatoire des effets sonores) sans jamais paniquer,
    /// que l'`AudioManager` soit disponible ou non (même esprit que le test
    /// ci-dessus). Passe par `sfx::play` (un vrai `Sfx`) plutôt qu'un WAV
    /// factice, et l'appelle deux fois pour exercer les deux chemins
    /// (décodage au premier appel, cache ensuite).
    #[test]
    fn play_bytes_with_varied_gain_and_pitch_never_panics() {
        let mut audio = Audio::new();
        crate::runtime::sfx::play(&mut audio, crate::runtime::sfx::Sfx::Jump);
        crate::runtime::sfx::play(&mut audio, crate::runtime::sfx::Sfx::Jump);
        audio.stop_all();
    }
}
