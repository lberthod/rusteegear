//! Le format d'un épisode (JSON) : épisode → plans → (caméra, objets, pistes, sous-titres, sons).
//! Tout est optionnel sauf `duration` : un plan minimal est « reste sur ce décor pendant 3 s ».
//! Référence complète et exemples : `docs/FILM.md`.

use serde::Deserialize;

fn d_width() -> u32 {
    1280
}
fn d_height() -> u32 {
    720
}
fn d_fps() -> u32 {
    30
}
fn d_ss() -> u32 {
    2
}
fn d_one() -> f32 {
    1.0
}
fn d_true() -> bool {
    true
}
fn d_min_distance() -> f32 {
    2.5
}
fn d_max_orbit() -> f32 {
    75.0
}
fn d_msaa() -> u32 {
    4
}
fn d_shadow() -> u32 {
    4096
}
fn d_motion() -> u32 {
    3
}
fn d_shutter() -> f32 {
    0.3
}

/// Plus grand côté (px) de la texture de rendu : limite usuelle des GPU (Metal, Vulkan).
pub const MAX_RENDER_DIM: u32 = 16384;

/// Verbes du pont `pilot` qu'un épisode peut lancer via `requests` (liste blanche).
///
/// Un épisode est un fichier JSON qu'on s'échange : il ne doit pas pouvoir écrire sur le
/// disque ni ouvrir de connexion. Sont donc **exclus** `scene_cmd` (`save` écrit un fichier
/// au chemin donné, `load`/`new` remplacent la scène — utiliser le champ `scene`/`demo` du
/// plan), `net` (connexion réseau), `screenshot` (écrit un PNG) et `auth`. Le Lua des
/// requêtes `lua` reste, lui, sandboxé (pas d'`os.execute`, d'`io`, de `require`).
pub const ALLOWED_REQUESTS: &[&str] = &[
    "console",
    "lua",
    "logs",
    "scene",
    "state",
    "input",
    "player",
    "camera",
    "object",
    "options",
    "add",
    "import",
    "get",
    "set",
    "delete",
    "duplicate",
    "damage",
];

/// Vérifie qu'une requête d'épisode est un objet dont le `cmd` est autorisé.
pub fn check_request(req: &serde_json::Value) -> Result<(), String> {
    let cmd = req
        .get("cmd")
        .and_then(|c| c.as_str())
        .ok_or("requête invalide : champ `cmd` manquant (chaîne attendue)")?;
    if ALLOWED_REQUESTS.contains(&cmd) {
        Ok(())
    } else {
        Err(format!(
            "commande `{cmd}` interdite dans un épisode (accès disque/réseau) — autorisées : {}",
            ALLOWED_REQUESTS.join(", ")
        ))
    }
}

/// Un épisode : réglages vidéo globaux + liste de plans mis bout à bout.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Episode {
    #[serde(default)]
    pub title: String,
    #[serde(default = "d_width")]
    pub width: u32,
    #[serde(default = "d_height")]
    pub height: u32,
    #[serde(default = "d_fps")]
    pub fps: u32,
    /// Suréchantillonnage : la scène est rendue `supersample`× plus grande puis réduite
    /// (le rendu headless n'a pas d'anti-crénelage MSAA). 1 = désactivé, 2 par défaut.
    #[serde(default = "d_ss")]
    pub supersample: u32,
    /// Échantillons MSAA du rendu 3D (1 à 8 ; repli automatique si le GPU ne les supporte pas).
    #[serde(default = "d_msaa")]
    pub msaa: u32,
    /// Côté (texels) de chaque cascade d'ombre : 4096 = ombres nettes (2048 dans l'éditeur).
    #[serde(default = "d_shadow")]
    pub shadow_size: u32,
    /// Sous-images par image vidéo, moyennées : **flou de mouvement** et bords plus doux
    /// (1 = désactivé ; 3 par défaut ; le rendu coûte ×N).
    #[serde(default = "d_motion")]
    pub motion_samples: u32,
    /// Fraction de l'intervalle entre deux images pendant laquelle l'« obturateur » reste
    /// ouvert (0.5 = obturateur 180°, l'aspect ciné ; 0.3 par défaut, plus net pour un dessin animé ;
    /// 1 = flou maximal).
    #[serde(default = "d_shutter")]
    pub shutter: f32,
    /// Chemin d'une police `.ttf`/`.otf` pour les sous-titres (défaut : une police
    /// arrondie du système si on la trouve, sinon celle embarquée par egui).
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub look: Look,
    pub shots: Vec<Shot>,
}

/// Post-traitement « dessin animé » appliqué à chaque image, après le rendu 3D.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct Look {
    /// Force du trait d'encre autour des formes (0 = aucun, 1 = franc).
    pub outline: f32,
    /// Seuil de contraste (0..1) au-delà duquel un bord reçoit un trait : plus bas = plus
    /// de traits, y compris dans les textures.
    pub edge_threshold: f32,
    /// Couleur de l'encre.
    pub ink: [f32; 3],
    /// Nombre d'aplats de couleur par canal (0 = pas de postérisation).
    pub levels: u32,
    /// Part de postérisation mélangée à l'image d'origine (0..1) : 1 = aplats nets.
    pub flatten: f32,
    /// Saturation (1 = inchangée).
    pub saturation: f32,
    /// Assombrissement des coins (0 = aucun).
    pub vignette: f32,
    /// Contraste autour du gris moyen (1 = inchangé) : chasse le voile laiteux du brouillard.
    pub contrast: f32,
    /// Chaleur de l'étalonnage (+ = plus chaud/doré, − = plus froid), de l'ordre de ±0.05.
    pub warmth: f32,
    /// Netteté (masque flou) : 0 = aucune, 0.5 = marquée.
    pub sharpen: f32,
    /// Part de la couleur locale dans la couleur du trait (0 = encre unie, 1 = trait
    /// couleur de l'objet, assombri) : des contours « dessinés à la main » plutôt que noirs.
    pub ink_tint: f32,
}

impl Default for Look {
    /// Le réglage « dessin animé » par défaut : trait d'encre, aplats doux, couleurs vives.
    fn default() -> Self {
        Self {
            outline: 1.0,
            edge_threshold: 0.10,
            ink: [0.07, 0.05, 0.10],
            levels: 5,
            flatten: 0.7,
            saturation: 1.22,
            vignette: 0.16,
            contrast: 1.14,
            warmth: 0.03,
            sharpen: 0.35,
            ink_tint: 0.25,
        }
    }
}

impl Look {
    /// Rendu brut, sans aucun traitement.
    pub fn none() -> Self {
        Self {
            outline: 0.0,
            edge_threshold: 0.16,
            ink: [0.0; 3],
            levels: 0,
            flatten: 0.0,
            saturation: 1.0,
            vignette: 0.0,
            contrast: 1.0,
            warmth: 0.0,
            sharpen: 0.0,
            ink_tint: 0.0,
        }
    }
}

/// Un plan : un décor (nouveau ou celui du plan précédent), une caméra, des acteurs.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shot {
    #[serde(default)]
    pub name: String,
    /// Durée du plan en secondes.
    pub duration: f32,
    /// Charge cette scène `.json` (chemin relatif au dossier de l'épisode ou au projet).
    #[serde(default)]
    pub scene: Option<String>,
    /// Charge cette démo embarquée (`hameau`, `temple`, `riviere`, `crowd`…).
    #[serde(default)]
    pub demo: Option<String>,
    /// Carton plein cadre (titre, intertitre, générique) : aucun décor 3D dans ce plan.
    #[serde(default)]
    pub card: Option<Card>,
    #[serde(default)]
    pub camera: Option<CamMove>,
    /// Nom d'un objet que la caméra garde au centre (sa cible suit l'objet).
    #[serde(default)]
    pub look_at: Option<String>,
    /// Décalage ajouté à la position de l'objet visé (ex. `[0, 1.2, 0]` = à hauteur de visage).
    #[serde(default)]
    pub look_offset: [f32; 3],
    /// Réglages posés au début du plan (position de départ, clip d'animation, couleur…).
    #[serde(default)]
    pub set: Vec<Patch>,
    /// Mouvements d'objets au cours du plan.
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub captions: Vec<Caption>,
    #[serde(default)]
    pub sounds: Vec<Sound>,
    /// Fondu depuis le noir (s) au début du plan.
    #[serde(default)]
    pub fade_in: f32,
    /// Fondu vers le noir (s) à la fin du plan.
    #[serde(default)]
    pub fade_out: f32,
    #[serde(default)]
    pub sky: Option<SkyPatch>,
    #[serde(default)]
    pub light: Option<LightPatch>,
    /// Requêtes brutes du pont `pilot` exécutées au début du plan
    /// (`{"cmd":"lua","src":"…"}`, `{"cmd":"console","arg":"…"}`…).
    #[serde(default)]
    pub requests: Vec<serde_json::Value>,
}

/// Carton plein cadre.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub text: String,
    #[serde(default)]
    pub subtitle: String,
    /// Couleur de fond haute (dégradé vertical vers `bg2`).
    #[serde(default = "card_bg")]
    pub bg: [f32; 3],
    #[serde(default = "card_bg2")]
    pub bg2: [f32; 3],
    #[serde(default = "card_fg")]
    pub color: [f32; 3],
}

fn card_bg() -> [f32; 3] {
    [0.98, 0.78, 0.30]
}
fn card_bg2() -> [f32; 3] {
    [0.93, 0.42, 0.28]
}
fn card_fg() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

/// Courbe d'accélération d'un mouvement.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Ease {
    Linear,
    /// Démarre doucement.
    In,
    /// Arrive doucement.
    Out,
    /// Démarre et arrive doucement (défaut).
    #[default]
    InOut,
    /// Dépasse un peu la cible puis revient (effet « ressort » de dessin animé).
    Spring,
}

/// Pose de caméra partielle : un champ absent garde la valeur courante (ou celle de départ).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CamPose {
    #[serde(default)]
    pub target: Option<[f32; 3]>,
    /// Degrés.
    #[serde(default)]
    pub yaw: Option<f32>,
    /// Degrés, positif = vue plongeante.
    #[serde(default)]
    pub pitch: Option<f32>,
    #[serde(default)]
    pub distance: Option<f32>,
    /// Champ de vision vertical (degrés).
    #[serde(default)]
    pub fov: Option<f32>,
}

/// Mouvement de caméra d'un plan : de `from` vers `to` (ou fixe si `to` est absent).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CamMove {
    #[serde(default)]
    pub from: CamPose,
    #[serde(default)]
    pub to: Option<CamPose>,
    #[serde(default)]
    pub ease: Ease,
    /// Rotation supplémentaire autour de la cible (degrés) répartie sur tout le plan.
    #[serde(default)]
    pub orbit: f32,
    /// Amplitude d'un tremblement (m) : impacts, explosions.
    #[serde(default)]
    pub shake: f32,
    /// Anti-obstruction : si un décor (mur, toit, arbre…) se trouve entre la cible et la
    /// caméra, celle-ci **tourne autour de la cible** jusqu'à une ligne de vue dégagée (et ne se
    /// rapproche que si aucune direction n'est libre) plutôt que de filmer à travers.
    #[serde(default = "d_true")]
    pub avoid: bool,
    /// Distance minimale (m) que l'anti-obstruction peut imposer.
    #[serde(default = "d_min_distance")]
    pub min_distance: f32,
    /// Plus grand écart de lacet (degrés, 0–180) dont l'anti-obstruction peut faire le tour de
    /// la cible. Au-delà, la caméra se rapproche au lieu de changer de côté. 0 = jamais de tour.
    #[serde(default = "d_max_orbit")]
    pub max_orbit: f32,
}

/// Réglage instantané d'un objet, posé au début du plan.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    /// Nom exact de l'objet (tous les objets de ce nom sont visés)…
    #[serde(default)]
    pub obj: Option<String>,
    /// …ou tous les objets dont le nom commence par ce préfixe (`"Errant"` = toute la foule)…
    #[serde(default)]
    pub prefix: Option<String>,
    /// …ou son index dans la scène.
    #[serde(default)]
    pub index: Option<usize>,
    #[serde(default)]
    pub pos: Option<[f32; 3]>,
    /// Rotation en degrés (XYZ).
    #[serde(default)]
    pub rot: Option<[f32; 3]>,
    #[serde(default)]
    pub scale: Option<Scale>,
    #[serde(default)]
    pub color: Option<[f32; 3]>,
    #[serde(default)]
    pub visible: Option<bool>,
    #[serde(default)]
    pub opacity: Option<f32>,
    #[serde(default)]
    pub emissive: Option<f32>,
    /// Clip d'animation squelettale à jouer (`idle`, `run`…).
    #[serde(default)]
    pub anim: Option<String>,
    /// Vitesse de lecture du clip (1 = normale).
    #[serde(default)]
    pub anim_speed: Option<f32>,
}

/// Échelle : un nombre (uniforme) ou `[x, y, z]`.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(untagged)]
pub enum Scale {
    Uniform(f32),
    Xyz([f32; 3]),
}

impl Scale {
    pub fn vec3(self) -> glam::Vec3 {
        match self {
            Scale::Uniform(s) => glam::Vec3::splat(s),
            Scale::Xyz([x, y, z]) => glam::Vec3::new(x, y, z),
        }
    }
}

/// Pose partielle d'un objet (début ou fin d'une piste).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoseSpec {
    #[serde(default)]
    pub pos: Option<[f32; 3]>,
    #[serde(default)]
    pub rot: Option<[f32; 3]>,
    #[serde(default)]
    pub scale: Option<Scale>,
}

/// Rebond de dessin animé : l'objet saute `count` fois, s'écrase au contact du sol.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bounce {
    /// Hauteur des sauts (m).
    pub height: f32,
    /// Nombre de rebonds sur la durée de la piste.
    pub count: f32,
    /// Écrasement au contact (0 = aucun, 0.3 = marqué).
    #[serde(default)]
    pub squash: f32,
}

/// Mouvement d'un objet dans le plan. Une piste n'écrit que les canaux qu'elle décrit
/// (position, rotation, échelle) ; la pose avant `start` est celle de départ, après `end` celle d'arrivée.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    #[serde(default)]
    pub obj: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub index: Option<usize>,
    /// Début de la piste (s depuis le début du plan).
    #[serde(default)]
    pub start: f32,
    /// Fin de la piste ; défaut = fin du plan.
    #[serde(default)]
    pub end: Option<f32>,
    #[serde(default)]
    pub from: PoseSpec,
    #[serde(default)]
    pub to: PoseSpec,
    /// Trajet en ligne brisée à vitesse constante (remplace `from.pos`/`to.pos`).
    #[serde(default)]
    pub path: Vec<[f32; 3]>,
    #[serde(default)]
    pub ease: Ease,
    /// Oriente l'objet dans le sens de son déplacement (lacet autour de Y).
    #[serde(default)]
    pub face_motion: bool,
    /// Correction du lacet (degrés) selon l'axe « avant » du modèle.
    #[serde(default)]
    pub yaw_offset: f32,
    #[serde(default)]
    pub bounce: Option<Bounce>,
}

/// Sous-titre / réplique, avec le nom du personnage qui parle.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Caption {
    pub text: String,
    #[serde(default)]
    pub speaker: String,
    #[serde(default)]
    pub start: f32,
    /// Fin ; défaut = fin du plan.
    #[serde(default)]
    pub end: Option<f32>,
    /// Couleur du nom du personnage.
    #[serde(default = "speaker_color")]
    pub speaker_color: [f32; 3],
}

fn speaker_color() -> [f32; 3] {
    [1.0, 0.86, 0.25]
}

/// Un son de la bande-son : bruitage synthétisé du moteur ou note de tube frappé.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sound {
    /// Instant dans le plan (s).
    #[serde(default)]
    pub at: f32,
    /// `jump`, `pickup`, `win`, `lose`, `hit`, `defeat`, `wave`, `ally`, `wake`.
    #[serde(default)]
    pub sfx: Option<String>,
    /// Note anglo-saxonne (`"A4"`, `"C#3"`) jouée au tube.
    #[serde(default)]
    pub tube: Option<String>,
    /// Volume 0..1.
    #[serde(default = "d_one")]
    pub force: f32,
}

/// Retouche du ciel (champs absents = inchangés).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkyPatch {
    pub horizon: Option<[f32; 3]>,
    pub zenith: Option<[f32; 3]>,
    pub fog_color: Option<[f32; 3]>,
    pub fog_density: Option<f32>,
    pub bloom: Option<f32>,
    pub sun_glow: Option<f32>,
}

/// Retouche de la lumière principale.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightPatch {
    pub dir: Option<[f32; 3]>,
    pub color: Option<[f32; 3]>,
    pub ambient: Option<f32>,
}

impl Episode {
    /// Lit et valide un épisode JSON.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("lecture de {} impossible : {e}", path.display()))?;
        Self::from_json(&text)
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let ep: Episode =
            serde_json::from_str(text).map_err(|e| format!("épisode JSON invalide : {e}"))?;
        ep.validate()?;
        Ok(ep)
    }

    fn validate(&self) -> Result<(), String> {
        if self.shots.is_empty() {
            return Err("l'épisode n'a aucun plan (`shots` vide)".into());
        }
        if !(1..=120).contains(&self.fps) {
            return Err(format!(
                "`fps` doit être entre 1 et 120 (reçu {})",
                self.fps
            ));
        }
        if !(16..=7680).contains(&self.width) || !(16..=4320).contains(&self.height) {
            return Err(format!(
                "taille vidéo hors limites : {}×{}",
                self.width, self.height
            ));
        }
        // yuv420p (H.264) impose des dimensions paires ; sans ce contrôle ffmpeg refuse
        // l'entrée après le premier plan et on ne voit qu'un « Broken pipe ».
        if !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
            return Err(format!(
                "`width` et `height` doivent être pairs (reçu {}×{})",
                self.width, self.height
            ));
        }
        if !(1..=4).contains(&self.supersample) {
            return Err("`supersample` doit être entre 1 et 4".into());
        }
        // La texture de rendu (taille × supersample) doit tenir dans la limite des GPU.
        let (rw, rh) = (
            self.width * self.supersample,
            self.height * self.supersample,
        );
        if rw > MAX_RENDER_DIM || rh > MAX_RENDER_DIM {
            return Err(format!(
                "rendu {rw}×{rh} (taille × `supersample`) : au plus {MAX_RENDER_DIM} px par côté — \
                 réduisez `supersample` ou la taille"
            ));
        }
        if !(1..=8).contains(&self.msaa) || !(1..=16).contains(&self.motion_samples) {
            return Err("`msaa` doit être entre 1 et 8, `motion_samples` entre 1 et 16".into());
        }
        if !(0.0..=1.0).contains(&self.shutter) {
            return Err("`shutter` doit être entre 0 et 1".into());
        }
        for (i, s) in self.shots.iter().enumerate() {
            if !(s.duration > 0.0 && s.duration <= 600.0) {
                return Err(format!(
                    "plan {} : `duration` doit être entre 0 et 600 s (reçu {})",
                    i + 1,
                    s.duration
                ));
            }
            if s.scene.is_some() && s.demo.is_some() {
                return Err(format!("plan {} : `scene` et `demo` sont exclusifs", i + 1));
            }
            if let Some(c) = &s.camera
                && (!(0.0..=180.0).contains(&c.max_orbit)
                    || !(0.0..=100.0).contains(&c.min_distance))
            {
                return Err(format!(
                    "plan {} : `camera.max_orbit` doit être entre 0 et 180° et `camera.min_distance` entre 0 et 100 m",
                    i + 1
                ));
            }
            for (k, req) in s.requests.iter().enumerate() {
                check_request(req).map_err(|e| format!("plan {} : requests[{k}] : {e}", i + 1))?;
            }
            for sound in &s.sounds {
                if sound.sfx.is_none() == sound.tube.is_none() {
                    return Err(format!(
                        "plan {} : un son doit avoir `sfx` OU `tube` (exactement un)",
                        i + 1
                    ));
                }
            }
        }
        Ok(())
    }

    /// Durée totale (s).
    pub fn total_seconds(&self) -> f32 {
        self.shots.iter().map(|s| s.duration).sum()
    }

    /// Nombre d'images d'un plan.
    pub fn shot_frames(&self, shot: &Shot) -> u32 {
        ((shot.duration * self.fps as f32).round() as u32).max(1)
    }

    /// Nombre total d'images de l'épisode.
    pub fn total_frames(&self) -> u32 {
        self.shots.iter().map(|s| self.shot_frames(s)).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_episode_gets_cartoon_defaults() {
        let ep = Episode::from_json(r#"{"shots":[{"duration":2}]}"#).unwrap();
        assert_eq!(
            (ep.width, ep.height, ep.fps, ep.supersample),
            (1280, 720, 30, 2)
        );
        assert!(ep.look.outline > 0.0 && ep.look.levels > 0);
        assert_eq!(ep.total_frames(), 60);
    }

    #[test]
    fn rejects_bad_episodes_with_a_clear_message() {
        assert!(
            Episode::from_json(r#"{"shots":[]}"#)
                .unwrap_err()
                .contains("aucun plan")
        );
        assert!(
            Episode::from_json(r#"{"shots":[{"duration":0}]}"#)
                .unwrap_err()
                .contains("duration")
        );
        assert!(
            Episode::from_json(r#"{"shots":[{"duration":1,"scene":"a","demo":"b"}]}"#)
                .unwrap_err()
                .contains("exclusifs")
        );
        assert!(
            Episode::from_json(r#"{"shots":[{"duration":1,"sounds":[{"at":0}]}]}"#)
                .unwrap_err()
                .contains("sfx")
        );
        assert!(Episode::from_json("{").unwrap_err().contains("invalide"));
    }

    #[test]
    fn scale_accepts_a_number_or_a_triplet() {
        let p: Patch = serde_json::from_str(r#"{"obj":"a","scale":2}"#).unwrap();
        assert_eq!(p.scale.unwrap().vec3(), glam::Vec3::splat(2.0));
        let p: Patch = serde_json::from_str(r#"{"obj":"a","scale":[1,2,3]}"#).unwrap();
        assert_eq!(p.scale.unwrap().vec3(), glam::Vec3::new(1.0, 2.0, 3.0));
    }

    #[test]
    fn unknown_keys_are_rejected_instead_of_silently_ignored() {
        // « form » pour « from » : sans deny_unknown_fields, le plan se rendrait sans caméra.
        let e = Episode::from_json(r#"{"shots":[{"duration":1,"camera":{"form":{"yaw":1}}}]}"#)
            .unwrap_err();
        assert!(e.contains("form"), "la clé fautive est citée : {e}");
        let e = Episode::from_json(r#"{"shots":[{"duration":1,"captons":[]}]}"#).unwrap_err();
        assert!(e.contains("captons"), "{e}");
        // Imbriqué : un look, une piste, un son, un patch.
        for bad in [
            r#"{"look":{"outlin":1},"shots":[{"duration":1}]}"#,
            r#"{"shots":[{"duration":1,"tracks":[{"obj":"a","frm":[0,0,0]}]}]}"#,
            r#"{"shots":[{"duration":1,"sounds":[{"sfx":"hit","att":0}]}]}"#,
            r#"{"shots":[{"duration":1,"set":[{"obj":"a","colour":[1,1,1]}]}]}"#,
            r#"{"lenght":3,"shots":[{"duration":1}]}"#,
        ] {
            assert!(Episode::from_json(bad).is_err(), "devrait échouer : {bad}");
        }
    }

    #[test]
    fn video_size_must_be_even_and_fit_the_gpu() {
        let ep = |w: u32, h: u32, ss: u32| {
            Episode::from_json(&format!(
                r#"{{"width":{w},"height":{h},"supersample":{ss},"shots":[{{"duration":1}}]}}"#
            ))
        };
        assert!(ep(1280, 720, 2).is_ok());
        assert!(ep(7680, 4320, 2).is_ok(), "15360 ≤ 16384");
        assert!(ep(641, 360, 1).unwrap_err().contains("pairs"));
        assert!(ep(640, 361, 1).unwrap_err().contains("pairs"));
        let e = ep(7680, 4320, 4).unwrap_err();
        assert!(e.contains("30720") && e.contains("supersample"), "{e}");
    }

    #[test]
    fn the_pilot_episode_stays_valid() {
        // Garde-fou : les contrôles stricts ne doivent pas casser l'épisode livré.
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/episodes/hameau_ep1.json"
        ))
        .unwrap();
        Episode::from_json(&text).unwrap();
    }

    #[test]
    fn requests_are_limited_to_a_whitelist_of_safe_verbs() {
        let ep = |req: &str| {
            Episode::from_json(&format!(
                r#"{{"shots":[{{"duration":1,"requests":[{req}]}}]}}"#
            ))
        };
        // Verbes légitimes (le pilote en utilise : lua, object, camera…).
        for ok in [
            r#"{"cmd":"lua","src":"return 1"}"#,
            r#"{"cmd":"object","op":"set","name":"a","color":[1,0,0]}"#,
            r#"{"cmd":"console","arg":"timescale 1"}"#,
            r#"{"cmd":"camera","yaw":10}"#,
        ] {
            assert!(ep(ok).is_ok(), "devrait passer : {ok}");
        }
        // Écriture disque, remplacement de scène, réseau, capture, auth : refusés au chargement.
        for bad in [
            r#"{"cmd":"scene_cmd","op":"save","path":"/tmp/x.json"}"#,
            r#"{"cmd":"scene_cmd","op":"load","path":"autre.json"}"#,
            r#"{"cmd":"net","op":"connect","url":"ws://x"}"#,
            r#"{"cmd":"screenshot","path":"/tmp/x.png"}"#,
            r#"{"cmd":"auth","token":"x"}"#,
            r#"{"cmd":"inconnu"}"#,
        ] {
            let e = ep(bad).unwrap_err();
            assert!(
                e.contains("interdite") && e.contains("requests[0]") && e.contains("plan 1"),
                "{bad} → {e}"
            );
        }
        assert!(ep(r#"{"src":"x"}"#).unwrap_err().contains("`cmd`"));
        assert!(ep(r#"3"#).unwrap_err().contains("`cmd`"));
    }

    #[test]
    fn camera_avoidance_defaults_and_bounds() {
        let ep = Episode::from_json(r#"{"shots":[{"duration":1,"camera":{"from":{"yaw":0}}}]}"#)
            .unwrap();
        let c = ep.shots[0].camera.as_ref().unwrap();
        assert!(c.avoid && c.min_distance == 2.5 && c.max_orbit == 75.0);
        for bad in [
            r#""max_orbit":181"#,
            r#""max_orbit":-1"#,
            r#""min_distance":-2"#,
        ] {
            let j = format!(r#"{{"shots":[{{"duration":1,"camera":{{{bad}}}}}]}}"#);
            assert!(
                Episode::from_json(&j).unwrap_err().contains("max_orbit"),
                "{bad}"
            );
        }
    }
}
