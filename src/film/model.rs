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

/// Un épisode : réglages vidéo globaux + liste de plans mis bout à bout.
#[derive(Debug, Clone, Deserialize)]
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
}

impl Default for Look {
    /// Le réglage « dessin animé » par défaut : trait d'encre, aplats doux, couleurs vives.
    fn default() -> Self {
        Self {
            outline: 0.85,
            edge_threshold: 0.16,
            ink: [0.07, 0.05, 0.10],
            levels: 6,
            flatten: 0.55,
            saturation: 1.25,
            vignette: 0.18,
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
        }
    }
}

/// Un plan : un décor (nouveau ou celui du plan précédent), une caméra, des acteurs.
#[derive(Debug, Clone, Deserialize)]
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
}

/// Réglage instantané d'un objet, posé au début du plan.
#[derive(Debug, Clone, Default, Deserialize)]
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
        if !(1..=4).contains(&self.supersample) {
            return Err("`supersample` doit être entre 1 et 4".into());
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
}
