//! Monde physique rapier3d, construit à l'entrée en mode Play.
//! Mappe les objets de la scène vers des corps rigides et recopie les poses.

use glam::{Quat, Vec3};
use rapier3d::control::{CharacterAutostep, CharacterLength, KinematicCharacterController};
use rapier3d::prelude::*;

use crate::scene::{MeshKind, Scene};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PhysicsKind {
    None,
    Static,
    Dynamic,
    /// Corps `kinematic_position_based` pour un objet déplacé **par script Lua**
    /// (créature qui erre, PNJ en patrouille…) : le script écrit librement
    /// `obj.x/y/z`, et `Physics::resolve_scripted_moves` fait passer ce déplacement
    /// par un `KinematicCharacterController` — l'objet glisse le long des murs, des
    /// objets fixes et du joueur au lieu de les traverser (et le joueur bute sur
    /// son collider en retour). Distinct de `Static` (qui ne suit pas un objet
    /// déplacé par script) et de `Dynamic` (dont le solveur écraserait la position
    /// écrite par le script à chaque pas).
    Kinematic,
}

/// Forme du collider en mode Play. `Auto` = déduite du mesh ; sinon forcée.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ColliderShape {
    #[default]
    Auto,
    Box,
    Sphere,
    Capsule,
    /// Collider fidèle à la géométrie importée : un triangle par triangle du mesh —
    /// pour un **décor statique** uniquement (`TriMesh` n'a pas de volume défini,
    /// rapier refuse un corps dynamique avec ce collider ; sans garde-fou, un objet
    /// dynamique en TriMesh traverserait tout sans jamais entrer en collision).
    /// Coûteux par rapport aux primitives, mais exact — un décor à la silhouette
    /// complexe (rochers, architecture) n'a plus besoin d'un `Box`/`ConvexHull`
    /// approximatif.
    TriMesh,
    /// Enveloppe convexe des vertices importés : plus fidèle qu'un `Box`, plus léger
    /// qu'un `TriMesh`, et **utilisable en dynamique** (contrairement à `TriMesh`) —
    /// le bon choix par défaut pour un décor importé non convexe qu'on veut quand
    /// même pouvoir faire bouger.
    ConvexHull,
    /// Cylindre droit ajusté à l'empreinte au sol du mesh importé (rayon =
    /// demi-étendue AABB locale la plus large en X/Z, hauteur = demi-étendue
    /// en Y), centré comme les autres primitives. Contrairement à
    /// `ConvexHull`/`TriMesh` (qui suivent la silhouette réelle, arrondie au
    /// sommet), un cylindre a des flancs **verticaux** sur toute sa hauteur :
    /// `max_slope_climb_angle` (cf. `PLAYER_MAX_SLOPE_CLIMB_DEG`) n'y trouve
    /// jamais de zone franchissable tant que l'obstacle dépasse
    /// `PLAYER_AUTOSTEP_HEIGHT`. Diagnostiqué le 15 septembre 2026 (démo
    /// Rivière) : un galet arrondi convexe (`ConvexHull` quasi identique au
    /// `TriMesh` sur ce genre de forme) laisse le joueur grimper jusqu'à son
    /// sommet en suivant sa pente locale ≤50°, sur plus d'1 m de hauteur —
    /// bien au-delà de tout plafond d'autostep. Réservé au décor dont on veut
    /// un obstacle bas franc (pas de sommet accessible), pas à un décor dont
    /// la silhouette réelle doit rester lisible en jeu (arbres, etc., qui
    /// gardent `ConvexHull`). Primitive analytique rapier : moins coûteuse par
    /// requête de collision qu'un `ConvexHull` (quickhull + GJK).
    Cylinder,
}

/// Multiplicateur d'accélération quand l'entrée **freine** (cible plus lente que la
/// vitesse courante le long du mouvement : relâchement, demi-tour, virage serré).
/// Départ progressif mais arrêt net : un freinage aussi mou que l'accélération donne
/// un personnage « savonnette » qui glisse au-delà de l'intention du joueur — les
/// jeux d'action freinent classiquement 1,5 à 2× plus fort qu'ils n'accélèrent.
const BRAKE_FACTOR: f32 = 2.0;

/// Fraction de l'accélération disponible **en l'air** : à 1.0 (ancien comportement),
/// la trajectoire d'un saut se pilote comme au sol, effet « téléguidé » irréel. Une
/// autorité réduite garde un ajustement possible mais laisse l'arc du saut engager —
/// la direction se choisit surtout à l'impulsion, comme attendu d'un saut crédible.
const AIR_CONTROL: f32 = 0.35;

/// Multiplicateur de gravité pendant la **descente** d'un saut/d'une chute. La
/// parabole symétrique de la gravité seule (montée = descente) donne un saut
/// flottant, « lunaire » ; retomber plus vite qu'on ne monte rend le saut vif et
/// lisible (recette standard des jeux de plateforme). N'affecte que la chute :
/// la hauteur de saut (`jump_height`, atteinte à la montée) reste exacte.
const FALL_GRAVITY_FACTOR: f32 = 1.6;

/// Hauteur maximale (m, absolue) qu'une marche automatique du contrôleur
/// cinématique du joueur (Sprint 103b) franchit sans ralentir — cf.
/// `KinematicCharacterController::autostep`. Absolue plutôt que relative à la
/// capsule : une marche d'escalier standard (~30 cm) ne dépend pas de la
/// taille du personnage. Livrable du sprint : « escalier montable ».
const PLAYER_AUTOSTEP_HEIGHT: f32 = 0.3;

/// Largeur minimale de replat (fraction du rayon de la capsule) exigée après
/// une marche automatique — sans ça, le joueur « grimperait » sur un rebord
/// trop étroit pour s'y tenir debout.
const PLAYER_AUTOSTEP_MIN_WIDTH: f32 = 0.5;

/// Pente maximale (degrés) que le joueur peut gravir sans glisser.
const PLAYER_MAX_SLOPE_CLIMB_DEG: f32 = 50.0;

/// Pente (degrés) au-delà de laquelle le joueur glisse automatiquement, même
/// à l'arrêt (`KinematicCharacterController::min_slope_slide_angle`).
const PLAYER_MIN_SLOPE_SLIDE_DEG: f32 = 45.0;

/// Distance de rattrapage au sol (fraction de la hauteur de la capsule,
/// `snap_to_ground`) : évite un décollement visible en descendant une
/// marche/pente à vitesse normale.
const PLAYER_SNAP_TO_GROUND: f32 = 0.2;

/// Vitesse de descente (m/s) appliquée aux corps kinématiques **scriptés**
/// (`PhysicsKind::Kinematic`, cf. `Physics::resolve_scripted_moves`) : les
/// scripts de patrouille ne pilotent que x/z, cette descente constante plaque
/// l'objet au sol (et le fait retomber d'un rebord) sans intégrer une vraie
/// chute libre — inutilement complexe pour un PNJ qui marche.
const SCRIPTED_FALL_SPEED: f32 = 3.0;

/// Nombre maximal de pas fixes consécutifs sautés par un corps scripté au
/// repos avant une résolution complète de contrôle (15 pas = 0,25 s à 60 Hz) :
/// filet si le sol change sous lui sans passer par `set_object_solid`, ou si
/// un autre corps s'est glissé contre lui (dépénétration).
const SCRIPTED_REST_RECHECK_STEPS: u32 = 15;

/// Distance (m) au-delà de laquelle `Physics::set_position` (Sprint 103c)
/// considère qu'un déplacement kinématique imposé hors de `move_shape` a pu
/// invalider l'état « au sol » mis en cache — largement au-dessus de ce
/// qu'une correction de réconciliation réseau normale déplace en un appel
/// (`CORRECTION_PULL`/`IDLE_SETTLE_PULL` dans `app::network_client`, bornées
/// par des fractions de `interpolation::SNAP_THRESHOLD` ≈ 0,5 m), pour ne
/// viser que les vraies téléportations (respawn, gros désync).
const TELEPORT_INVALIDATES_GROUND: f32 = 1.0;

/// État propre au contrôleur cinématique du joueur (Sprint 103b) : un corps
/// `kinematic_position_based` n'a pas de `linvel` géré par rapier (il est
/// déplacé par consigne, pas par force/vitesse) — on garde donc nous-mêmes la
/// vitesse horizontale visée, la vitesse verticale, et le dernier statut « au
/// sol » renvoyé par `move_shape` (utilisé au tick suivant, pas de requête de
/// sol à chaque appel).
#[derive(Clone, Copy)]
struct KinematicState {
    hvel: Vec3,
    vspeed: f32,
    grounded: bool,
    /// Pas écoulés depuis le dernier contact au sol — « coyote time » du mode
    /// plateformer 2D (`Physics::platformer_feel`) : sauter juste après avoir
    /// quitté un rebord marche encore pendant `COYOTE_TICKS` pas.
    air_ticks: u32,
}

/// Coyote time (pas de 1/60 s) et vitesse verticale résiduelle quand le saut est
/// relâché en pleine montée (« saut à hauteur variable ») — mode plateformer 2D
/// seulement (`Physics::platformer_feel`), le contrôleur 3D historique est inchangé.
const COYOTE_TICKS: u32 = 6;
const JUMP_CUT_SPEED: f32 = 4.0;

pub struct Physics {
    /// Scène en mode plateformer 2D (`Scene::platformer`) : saut à hauteur
    /// variable + coyote time dans `control_kinematic`.
    platformer_feel: bool,
    bodies: RigidBodySet,
    colliders: ColliderSet,
    gravity: Vector,
    integration: IntegrationParameters,
    pipeline: PhysicsPipeline,
    islands: IslandManager,
    broad: DefaultBroadPhase,
    narrow: NarrowPhase,
    impulse: ImpulseJointSet,
    multibody: MultibodyJointSet,
    ccd: CCDSolver,
    /// (index d'objet, handle) pour les corps dynamiques à recopier.
    dynamic: Vec<(usize, RigidBodyHandle)>,
    /// (index d'objet, handle) pour les objets **pilotables** dynamiques (IA
    /// poursuivante, recul/knockback) — le joueur n'y est plus depuis le
    /// Sprint 103b, cf. `kinematic` ci-dessous.
    controlled: Vec<(usize, RigidBodyHandle)>,
    /// (index d'objet, handle, état) pour le(s) joueur(s) (Sprint 103b) :
    /// corps `kinematic_position_based`, piloté par `KinematicCharacterController`
    /// plutôt que par vitesse/force — gère nativement pentes, marches et snap
    /// au sol, contrairement à l'ancienne heuristique `cur.y.abs() < 1.0`.
    kinematic: Vec<(usize, RigidBodyHandle, KinematicState)>,
    /// (index d'objet, handle) pour les objets **scriptés** à collisions
    /// (`PhysicsKind::Kinematic`) : corps `kinematic_position_based` dont le
    /// déplacement écrit par le script Lua est résolu chaque pas par
    /// `resolve_scripted_moves` (glisse contre murs/objets fixes/joueur).
    scripted: Vec<(usize, RigidBodyHandle)>,
    /// Déplacement **réellement résolu** au dernier pas de chaque corps scripté
    /// (index d'objet → delta), cf. `resolve_scripted_moves` — plateformes
    /// mobiles du mode plateformer 2D : un joueur posé dessus est emporté
    /// d'autant (`control_kinematic`), sans quoi le contrôleur cinématique le
    /// laisserait glisser sur place et la plateforme partirait sous ses pieds.
    scripted_delta: std::collections::HashMap<usize, Vec3>,
    /// Corps scriptés **au repos** (index d'objet → pas sautés depuis la
    /// dernière résolution complète), cf. `resolve_scripted_moves` : un objet
    /// posé au sol dont le script ne demande ni déplacement ni rotation n'a
    /// pas besoin du `KinematicCharacterController` (réponse connue : il ne
    /// bouge pas). Coûteux pour les grands colliders contre le terrain (jusqu'à
    /// 2 ms par boss dans Rivière, mesuré le 24 septembre 2026). Vidé par
    /// `set_position`/`set_object_solid` (le monde a changé sous lui).
    scripted_rest: std::collections::HashMap<usize, u32>,
    /// Pas pendant lesquels aucun corps ne peut **entrer** au repos, après un
    /// changement du monde (`set_object_solid`) : un collider désactivé reste
    /// dans la broad-phase jusqu'au `step` suivant, un corps « posé » sur un sol
    /// qui vient de disparaître se serait rendormi dessus (constaté en test).
    scripted_rest_cooldown: u32,
    /// Déplacement réellement effectué au dernier pas de chaque **joueur** (index
    /// d'objet → delta) : un joueur posé sur la tête de l'autre (coop du
    /// plateformer 2D) est emporté comme sur une plateforme mobile.
    player_delta: std::collections::HashMap<usize, Vec3>,
    /// Sols qui poussent (tapis roulant, sable) : index d'objet → vitesse X
    /// (u/s) appliquée au joueur posé dessus — objets dont le `tag` est
    /// `conveyor:<vitesse>` (plateformer 2D).
    conveyors: std::collections::HashMap<usize, f32>,
    /// Zones de jeu pilotées par les scripts (plateformer 2D) : échelle de
    /// gravité du joueur, vent (vitesse X ajoutée en l'air), échelle de vitesse.
    pub gravity_scale: f32,
    pub wind_x: f32,
    pub speed_scale: f32,
    /// Collider → index d'objet, pour **tous** les colliders construits (statiques
    /// inclus, contrairement à `dynamic`/`controlled`/`kinematic` qui ne suivent que
    /// ce qui doit être recopié/piloté chaque frame) — nécessaire pour retrouver
    /// quel objet une requête spatiale (`raycast`/`overlap_sphere`) a touché.
    collider_owner: std::collections::HashMap<ColliderHandle, usize>,
    /// (index d'objet, collider **capteur**) des zones de déclenchement
    /// (`SceneObject::trigger`) — cf. `sensor_overlaps`.
    sensors: Vec<(usize, ColliderHandle)>,
    /// Suivi des **débuts de contact** solides (`obj.hit`, cf. `take_hits`) :
    /// actif seulement si un script de la scène lit `obj.hit` — sans ça, aucun
    /// coût par pas (parcours de toutes les paires de contact) pour les scènes
    /// qui ne s'en servent pas.
    track_hits: bool,
    /// Paires d'objets (index triés) en contact solide au dernier pas — un
    /// contact n'est signalé qu'à son **début**, pas tant qu'il dure (une bille
    /// posée sur un tube ne le refait pas sonner à chaque pas).
    touching: std::collections::HashSet<(usize, usize)>,
    /// Débuts de contact accumulés depuis le dernier `take_hits` : (objet a,
    /// objet b, vitesse relative d'impact en m/s, mesurée avant le pas).
    hits: Vec<(usize, usize, f32)>,
    /// BVH de requête mémoïsée entre deux mutations du monde (cf.
    /// `with_query_bvh`) : les sondes des créatures lancent jusqu'à
    /// 60 rayons par tick sur une scène dense — reconstruire la BVH jetable à
    /// chaque appel redevenait O(rayons × colliders). `RefCell` car les requêtes
    /// prennent `&self` ; `Physics` vit dans `AppState`, mono-thread.
    query_cache: std::cell::RefCell<Option<rapier3d::parry::partitioning::Bvh>>,
}

impl Physics {
    /// Paires (zone, objet) dont le collider **capteur** de la zone recoupe
    /// actuellement un collider de l'objet — tout corps rapier compte (joueur,
    /// caisse dynamique, créature cinématique…), pas seulement le joueur comme
    /// l'ancien test d'AABB de `obj.triggered`. Lu après `step` (rapier met à jour
    /// les intersections de capteurs pendant le pas) ; exposé aux scripts via
    /// `obj.overlapped`/`obj.overlap_count`/`obj.overlap_names`. Une zone ne se
    /// détecte jamais elle-même (même corps : rapier ignore la paire).
    pub fn sensor_overlaps(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for &(zone, handle) in &self.sensors {
            for (h1, h2, intersecting) in self.narrow.intersection_pairs_with(handle) {
                if !intersecting {
                    continue;
                }
                let other = if h1 == handle { h2 } else { h1 };
                if let Some(&owner) = self.collider_owner.get(&other)
                    && owner != zone
                    && !out.contains(&(zone, owner))
                {
                    out.push((zone, owner));
                }
            }
        }
        out
    }

    /// Débuts de contact solide (objet a, objet b, vitesse d'impact m/s)
    /// survenus depuis le dernier appel — vidés à la lecture. Exposés aux
    /// scripts des **deux** objets via `obj.hit`/`obj.hit_speed`/`obj.hit_names`
    /// (instrument `tube()` : la note sonne quand une bille touche le tube).
    /// Toujours vide si aucun script de la scène ne lit `obj.hit` (cf. `track_hits`).
    pub fn take_hits(&mut self) -> Vec<(usize, usize, f32)> {
        std::mem::take(&mut self.hits)
    }

    /// Nombre d'articulations (`SceneObject::joint`) réellement construites.
    pub fn joint_count(&self) -> usize {
        self.impulse.len()
    }
}

/// Résultat d'un `Physics::raycast` : point d'impact (monde), distance parcourue
/// depuis l'origine, et index de l'objet touché (`None` si le collider touché n'a
/// pas été retrouvé dans `collider_owner` — ne doit pas arriver en pratique, tous
/// les colliders construits par `build` y sont enregistrés).
pub struct RaycastHit {
    pub point: Vec3,
    pub distance: f32,
    pub index: Option<usize>,
}

mod build;
mod control;
mod query;
mod step;

#[cfg(test)]
mod tests;
