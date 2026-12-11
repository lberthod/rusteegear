//! Registre des démos embarquées (roadmap audit 2026-10-20, 4.1).
//!
//! Une seule table, [`DEMOS`], alimente tous les points d'entrée qui étaient
//! auparavant des aiguillages écrits à la main, un par fichier :
//!
//! - le menu Fichier › Démos de l'éditeur (`editor::menus::menu_fichier`) ;
//! - le changement de scène confirmé (`SceneSwitch::Demo`, exécuté par
//!   `gfx::renderer::frame::perform_scene_switch`) ;
//! - la commande console / pilot `demo <nom>` (`AppState::run_console_command`) ;
//! - `--demo=<nom>` (desktop) et `?scene=<nom>` (web) en mode Player (`lib.rs`).
//!
//! **Ajouter une démo** : construire sa scène dans `scene/demos/<nom>.rs`, puis
//! ajouter une entrée [`DemoSpec`] ici. Rien d'autre à toucher dans l'éditeur, le
//! renderer, la console ou le lanceur. Une démo simple n'a pas besoin de chargeur
//! dédié :
//!
//! ```ignore
//! load: |app| app.load_demo_scene(Scene::ma_demo(), DemoSetup {
//!     objective: Some(RoundObjective::Boss),
//!     ..DemoSetup::default()
//! }),
//! ```

use std::fmt;

use super::AppState;
use super::demos::DemoSetup;
use crate::scene::Scene;

/// Sous-menu de Fichier › Démos où apparaît une entrée.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoSection {
    Start,
    Games,
    Multiplayer,
    Technical,
}

impl DemoSection {
    /// Ordre d'affichage des sous-menus.
    pub const ALL: [DemoSection; 4] = [
        DemoSection::Start,
        DemoSection::Games,
        DemoSection::Multiplayer,
        DemoSection::Technical,
    ];

    pub fn title(self) -> &'static str {
        match self {
            DemoSection::Start => "⭐  Commencer",
            DemoSection::Games => "🎮  Jeux jouables",
            DemoSection::Multiplayer => "🌐  Modes multijoueur",
            DemoSection::Technical => "🧰  Exemples techniques",
        }
    }
}

/// Bouton du menu Démos. Une démo peut en avoir plusieurs, dans des sous-menus
/// différents (Zombies est à la fois un jeu local et le mode Vagues).
#[derive(Clone, Copy, Debug)]
pub struct MenuEntry {
    pub section: DemoSection,
    pub label: &'static str,
    pub hint: &'static str,
}

/// Comportement d'une démo lancée directement en mode Player
/// (`--demo=<nom>`, `?scene=<nom>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerLaunch {
    /// Non proposée en mode Player : la scène embarquée reste chargée.
    No,
    /// Jeu solo : pas d'écran d'accueil ni de serveur, la partie démarre
    /// directement (exercice guidé, jeu sans dimension en ligne).
    Solo,
    /// Monde partagé : même écran d'accueil « Jouer en ligne / seul » que le
    /// hameau, avec cette scène déjà chargée.
    Online,
}

/// Une démo embarquée et tout ce qu'il faut pour l'exposer.
pub struct DemoSpec {
    /// Noms acceptés par la console et `--demo=` ; le premier est l'identifiant.
    pub names: &'static [&'static str],
    /// Boutons du menu Démos (vide : console et Player seulement).
    pub menu: &'static [MenuEntry],
    /// Réponse de la console une fois la démo chargée.
    pub loaded: &'static str,
    pub player: PlayerLaunch,
    /// Remplace la scène courante par la démo et réinitialise l'état de jeu.
    pub load: fn(&mut AppState),
}

impl DemoSpec {
    /// Identifiant stable (premier nom).
    pub fn id(&self) -> &'static str {
        self.names[0]
    }
}

impl fmt::Debug for DemoSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DemoSpec").field("id", &self.id()).finish()
    }
}

/// Démo désignée par un de ses noms (sensible à la casse, comme la console).
pub fn find(name: &str) -> Option<&'static DemoSpec> {
    DEMOS.iter().find(|d| d.names.contains(&name))
}

/// Boutons d'un sous-menu, dans l'ordre de [`DEMOS`].
pub fn menu_entries(
    section: DemoSection,
) -> impl Iterator<Item = (&'static DemoSpec, &'static MenuEntry)> {
    DEMOS.iter().flat_map(move |d| {
        d.menu
            .iter()
            .filter(move |e| e.section == section)
            .map(move |e| (d, e))
    })
}

/// Identifiants de toutes les démos, séparés par des virgules (aide console).
pub fn ids() -> String {
    DEMOS
        .iter()
        .map(DemoSpec::id)
        .collect::<Vec<_>>()
        .join(", ")
}

impl AppState {
    /// Charge la démo désignée par `name` (cf. [`find`]). Rend `false` si le nom
    /// est inconnu, la scène courante restant alors en place.
    pub fn load_demo(&mut self, name: &str) -> bool {
        match find(name) {
            Some(spec) => {
                (spec.load)(self);
                true
            }
            None => false,
        }
    }
}

const fn entry(section: DemoSection, label: &'static str, hint: &'static str) -> MenuEntry {
    MenuEntry {
        section,
        label,
        hint,
    }
}

use DemoSection::{Games, Multiplayer, Start, Technical};

/// Toutes les démos embarquées. L'ordre est celui des menus et de l'aide console.
pub static DEMOS: &[DemoSpec] = &[
    DemoSpec {
        names: &["mmorpg"],
        menu: &[entry(
            Start,
            "🌐  Démo MMORPG (scène centrale, multijoueur PC ↔ mobile)",
            "La scène chargée au démarrage de l'éditeur : hameau, ménagerie de créatures, \
             joueur pilotable (joystick + saut), pensée pour voir un client desktop et un \
             APK se déplacer l'un par rapport à l'autre",
        )],
        loaded: "démo MMORPG chargée",
        player: PlayerLaunch::No,
        load: AppState::load_mmorpg_demo,
    },
    DemoSpec {
        names: &["zombies"],
        menu: &[
            entry(
                Games,
                "🧟  Zombies (local, sans réseau)",
                "Manches de monstres (Rôdeur/Coureur/Brute) qui poursuivent le joueur, style Call of Zombies",
            ),
            entry(
                Multiplayer,
                "🧟  Vagues (RoundObjective::Vagues)",
                "Manches successives jusqu'à la dernière vidée — mode par défaut des salons multijoueur",
            ),
        ],
        loaded: "démo zombies chargée",
        player: PlayerLaunch::No,
        load: AppState::load_zombies_demo,
    },
    DemoSpec {
        names: &["roguelike"],
        menu: &[entry(
            Games,
            "🗡  Donjon (roguelike, 3 salles)",
            "3 salles à vider une à une (porte fermée jusqu'à la précédente vidée), arme de départ tirée au sort",
        )],
        loaded: "démo roguelike chargée",
        player: PlayerLaunch::No,
        load: AppState::load_roguelike_demo,
    },
    DemoSpec {
        names: &["tower"],
        menu: &[entry(
            Games,
            "🗼  Tour d'ascension (platforming)",
            "Style différent : grimpe la tour en spirale, aucune arme ni combat, éviter le vide",
        )],
        loaded: "démo tour chargée",
        player: PlayerLaunch::No,
        load: AppState::load_tower_demo,
    },
    DemoSpec {
        names: &["temple"],
        menu: &[entry(
            Games,
            "🏃  Course infinie (style Temple Run)",
            "Course automatique + changement de voie + saut : esquive les obstacles, ramasse les pièces",
        )],
        loaded: "démo temple run chargée",
        player: PlayerLaunch::No,
        load: AppState::load_temple_run_demo,
    },
    DemoSpec {
        names: &["brawl"],
        menu: &[entry(
            Games,
            "🥊  Duel (façon Tekken/Smash Bros)",
            "Arène flottante, un rival à plusieurs coups avant de tomber, ring out possible (le vide sous l'arène est mortel)",
        )],
        loaded: "démo brawl chargée",
        player: PlayerLaunch::No,
        load: AppState::load_brawl_demo,
    },
    DemoSpec {
        names: &["survie"],
        menu: &[entry(
            Multiplayer,
            "❤  Survie (RoundObjective::Survie)",
            "Vagues qui recommencent en boucle une fois la dernière vidée : survivre le plus longtemps possible plutôt que gagner à la dernière manche",
        )],
        loaded: "démo survie chargée",
        player: PlayerLaunch::No,
        load: AppState::load_survie_demo,
    },
    DemoSpec {
        names: &["boss"],
        menu: &[entry(
            Multiplayer,
            "👑  Boss (RoundObjective::Boss)",
            "Arène fermée, un adversaire unique à PV massifs et contact doublé (RoundObjective::Boss)",
        )],
        loaded: "démo boss chargée",
        player: PlayerLaunch::No,
        load: AppState::load_boss_demo,
    },
    DemoSpec {
        names: &["reeduc", "reeducation"],
        menu: &[entry(
            Multiplayer,
            "🎯  Rééducation (mobilité guidée, caméra ou joystick)",
            "Portage de Mouvéo : atteindre des cibles lumineuses avec le poignet, le genou, la cheville ou les hanches, \
             puis revenir en position neutre — 8 exercices, série, régularité, bilan. Suivi caméra (MediaPipe) sur la \
             page web reeduc.html ; ici, le point suivi se pilote au joystick ou aux flèches (mode démo)",
        )],
        loaded: "démo rééducation chargée",
        // Exercice guidé en solo, pas un monde partagé (page web reeduc.html).
        player: PlayerLaunch::Solo,
        load: AppState::load_reeducation_demo,
    },
    DemoSpec {
        names: &["riviere", "cascade", "water"],
        menu: &[entry(
            Multiplayer,
            "🏞  Rivière & cascade (vitrine de rendu)",
            "Vallée boisée, rivière sinueuse et cascade : shader d'eau animé (vagues, \
             reflets, écume), terrain texturé, brume — se promener au joystick/WASD",
        )],
        loaded: "démo rivière & cascade chargée",
        // Monde multijoueur à part entière depuis le 14 septembre 2026 : salon
        // partagé `net::protocol::RIVIERE_LOBBY`, chargé par le serveur de
        // production via `Room::for_world` (cf. docs/RIVIERE_CASCADE.md).
        player: PlayerLaunch::Online,
        load: AppState::load_riviere_demo,
    },
    DemoSpec {
        names: &["escorte"],
        menu: &[entry(
            Multiplayer,
            "🛒  Escorte (RoundObjective::Escorte)",
            "Convoi lent à mener d'un bout à l'autre d'un couloir, ciblé en priorité par les créatures (RoundObjective::Escorte)",
        )],
        loaded: "démo escorte chargée",
        player: PlayerLaunch::No,
        load: AppState::load_escorte_demo,
    },
    DemoSpec {
        names: &["controleur", "controller"],
        menu: &[entry(
            Technical,
            "🕹  Contrôleur (joystick + saut, sans script)",
            "Joueur pilotable au joystick, saut sur bouton, collisions avec le décor",
        )],
        loaded: "démo contrôleur chargée",
        player: PlayerLaunch::No,
        load: AppState::load_controller_demo,
    },
    DemoSpec {
        names: &["mobile"],
        menu: &[entry(
            Technical,
            "🎮  Mobile (jouable)",
            "Charge une scène : joystick + bouton Saut + personnage scripté",
        )],
        loaded: "démo mobile chargée",
        player: PlayerLaunch::No,
        load: AppState::load_mobile_demo,
    },
    DemoSpec {
        names: &["gameplay"],
        menu: &[entry(
            Technical,
            "🎯  Gameplay/API (complète)",
            "Joystick + gyroscope + saut + zone de danger + barre de vie + tap",
        )],
        loaded: "démo gameplay chargée",
        player: PlayerLaunch::No,
        load: AppState::load_gameplay_demo,
    },
    DemoSpec {
        names: &["components"],
        menu: &[entry(
            Technical,
            "🧩  Composants (Controller/Audio/Combat)",
            "Référence minimale : un objet par composant optionnel, pas un niveau de jeu",
        )],
        loaded: "démo composants chargée",
        player: PlayerLaunch::No,
        load: AppState::load_components_demo,
    },
    DemoSpec {
        names: &["carillon"],
        menu: &[entry(
            Technical,
            "🎵  Carillon à billes (tube())",
            "Des billes dévalent des tubes accordés et jouent le thème de Zelda : \
             instrument Lua tube(note, force) déclenché par obj.hit",
        )],
        loaded: "carillon à billes chargé (lance Play pour l'entendre)",
        player: PlayerLaunch::No,
        load: |app| app.load_demo_scene(Scene::carillon_demo(), DemoSetup::default()),
    },
    DemoSpec {
        names: &["crowd"],
        menu: &[entry(
            Technical,
            "⚔  Crowd runner (portes, horde, boss)",
            "L'armée avance seule : les flèches choisissent les portes +/×/−, puis elle tire \
             sur une horde de 300 et affronte un boss",
        )],
        loaded: "crowd runner chargé (lance Play, flèches gauche/droite pour les portes)",
        player: PlayerLaunch::Solo,
        load: |app| app.load_demo_scene(Scene::crowd_demo(), DemoSetup::default()),
    },
    DemoSpec {
        names: &["herroad"],
        menu: &[],
        loaded: "HerRoad chargée (lance Play pour rouler)",
        player: PlayerLaunch::Solo,
        load: AppState::load_herroad_demo,
    },
    DemoSpec {
        names: &["hameau", "player"],
        menu: &[],
        loaded: "scène du jeu (hameau) chargée",
        // En mode Player, c'est déjà la scène chargée par défaut.
        player: PlayerLaunch::No,
        load: AppState::load_embedded_player_scene,
    },
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn demo_names_are_unique() {
        let mut seen = HashSet::new();
        for d in DEMOS {
            assert!(!d.names.is_empty(), "démo sans nom");
            for n in d.names {
                assert!(seen.insert(*n), "nom de démo en double : {n}");
            }
        }
    }

    #[test]
    fn every_menu_section_has_entries() {
        for section in DemoSection::ALL {
            assert!(
                menu_entries(section).next().is_some(),
                "sous-menu vide : {section:?}"
            );
        }
    }

    #[test]
    fn player_launch_modes_are_preserved() {
        // Comportement de `--demo=` / `?scene=` avant le registre (lib.rs).
        for (name, mode) in [
            ("reeduc", PlayerLaunch::Solo),
            ("reeducation", PlayerLaunch::Solo),
            ("herroad", PlayerLaunch::Solo),
            ("crowd", PlayerLaunch::Solo),
            ("riviere", PlayerLaunch::Online),
            ("cascade", PlayerLaunch::Online),
            ("water", PlayerLaunch::Online),
        ] {
            assert_eq!(find(name).map(|d| d.player), Some(mode), "{name}");
        }
        let playable = DEMOS
            .iter()
            .filter(|d| d.player != PlayerLaunch::No)
            .count();
        assert_eq!(
            playable, 4,
            "nouvelle démo jouable en Player : mettre ce test à jour"
        );
    }

    #[test]
    fn unknown_demo_leaves_scene_alone() {
        let mut app = AppState::new();
        let before = app.scene.objects.len();
        assert!(!app.load_demo("inexistante"));
        assert_eq!(app.scene.objects.len(), before);
    }

    #[test]
    fn every_demo_loads_and_detaches_from_its_file() {
        let mut app = AppState::new();
        for d in DEMOS {
            app.scene_file = Some("ancienne.json".into());
            app.selection = Some(0);
            (d.load)(&mut app);
            assert!(app.scene_file.is_none(), "{} : scene_file conservé", d.id());
            assert!(app.selection.is_none(), "{} : sélection conservée", d.id());
            assert!(!app.scene.objects.is_empty(), "{} : scène vide", d.id());
        }
    }
}
