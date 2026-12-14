# Mode film — une mini-série avec les scènes RusteeGear

> `cargo run --release --bin film -- episodes/hameau_ep1.json` → `film_out/hameau_ep1.mp4`
> Livré le 14 décembre 2026. Épisode pilote : [`episodes/hameau_ep1.json`](../episodes/hameau_ep1.json)
> (24 s, 7 plans, rendu en ~15 s sur le Mac de dev).

Un **épisode** est un fichier JSON : une suite de **plans**. Chaque plan charge un décor
(une démo ou une scène `.json`), place une caméra qui bouge, anime des objets, affiche des
sous-titres et déclenche des sons. Le binaire `film` joue l'épisode **image par image, hors
temps réel** (rendu headless wgpu, 1/fps de seconde par image) : le résultat est identique
d'un run à l'autre, quelle que soit la vitesse de la machine. Chaque image reçoit le look
« dessin animé » puis part dans `ffmpeg` (H.264 + AAC).

Pas de Play, pas de physique, pas de scripts : la scène reste exactement ce que le plan a posé.
Seules les **animations squelettales** (clips `Walk`, `Idle`, `Jump`…) tournent.

## Commandes

| Commande | Effet |
|---|---|
| `film ep.json` | Rend toute la vidéo → `film_out/<nom>.mp4` |
| `film ep.json --scale 0.5` | Brouillon rapide (moitié de résolution) |
| `film ep.json --sheet planche.png` | **Planche-contact** : 3 images par plan, une ligne par plan. À utiliser sans modération pour régler les cadrages (~5 s) |
| `film ep.json --still 3@1.5 x.png` | Une image : plan 3, à 1,5 s |
| `film ep.json --shot 3` | Seulement le plan 3 (les plans de continuité qui le précèdent sont rejoués sans rendu) |
| `film ep.json --frames dossier/` | Écrit des PNG au lieu d'un mp4 (sans ffmpeg) |
| `film ep.json --no-audio` | Sans bande-son |
| `film --dump hameau [filtre]` | Liste les objets d'une démo ou d'une scène `.json` : index, nom, position, **clips d'animation** — pour écrire un épisode |

## Format

```jsonc
{
  "title": "…",
  "width": 1280, "height": 720, "fps": 30,
  "supersample": 2,                 // rendu 2× puis réduction = anti-crénelage (défaut 2)
  "font": "/chemin/police.ttf",     // optionnel (défaut : police arrondie système)
  "look": { "outline": 0.85, "levels": 6, "flatten": 0.55, "saturation": 1.25,
            "vignette": 0.18, "edge_threshold": 0.16, "ink": [0.07, 0.05, 0.10] },
  "shots": [ … ]
}
```

`look` par défaut = dessin animé (trait d'encre par détection de contours + aplats de couleur
+ saturation). Pour un rendu brut : `"look": {"outline": 0, "levels": 0, "saturation": 1, "vignette": 0}`.

### Un plan

| Champ | Rôle |
|---|---|
| `duration` | Durée en secondes (**seul champ obligatoire**) |
| `demo` / `scene` | Charge une démo embarquée (`hameau`, `temple`, `riviere`, `crowd`…) ou une scène `.json`. **Absent = on reste dans le décor du plan précédent** (plans de continuité) |
| `card` | Carton plein cadre `{text, subtitle, bg, bg2, color}` — titre, intertitre, générique (aucun décor) |
| `camera` | `{from, to, ease, orbit, shake}` — `from`/`to` = `{target:[x,y,z], yaw, pitch, distance, fov}` (degrés ; champ absent = valeur courante). `orbit` = degrés de rotation supplémentaires ; `shake` = tremblement en mètres |
| `look_at` | Nom d'un objet que la caméra garde au centre (+ `look_offset:[x,y,z]`) |
| `set` | Réglages posés au début du plan : `{obj\|prefix\|index, pos, rot, scale, color, visible, opacity, emissive, anim, anim_speed}` |
| `tracks` | Mouvements d'objets (voir ci-dessous) |
| `captions` | `{text, speaker, start, end}` — sous-titres avec nom du personnage |
| `sounds` | `{at, sfx:"jump"}` ou `{at, tube:"E4", force}` |
| `fade_in`, `fade_out` | Fondus depuis/vers le noir (s) |
| `sky`, `light` | Retouches du ciel (`horizon`, `zenith`, `fog_color`, `fog_density`, `bloom`, `sun_glow`) et de la lumière (`dir`, `color`, `ambient`) |
| `requests` | Requêtes brutes du pont `pilot` (`{"cmd":"lua",…}`) exécutées au début du plan |

**Caméra** : l'œil est à `target + distance·(cos p·sin yaw, sin p, cos p·cos yaw)` — `yaw 0` =
la caméra est au sud (+Z) et regarde vers le nord ; `pitch` positif = vue plongeante. La
caméra ne gère **pas** les collisions : si un mur ou un toit passe devant, montez le `pitch`,
changez le `yaw` ou reculez (c'est le travail du repérage avec `--sheet`).

**Pistes** (`tracks`) — une piste n'écrit que les canaux qu'elle décrit :

```jsonc
{ "obj": "Joueur", "start": 0.5, "end": 3,      // ou "prefix": "Errant" / "index": 772
  "from": {"pos":[0,0,0], "rot":[0,90,0], "scale":1.2},   // facultatif : pose courante
  "to":   {"pos":[4,0,0]},
  "path": [[0,0,0],[4,0,0],[4,0,4]],            // ligne brisée à vitesse constante
  "ease": "linear",                              // linear | in | out | inout | spring
  "face_motion": true, "yaw_offset": 0,          // l'objet regarde où il va
  "bounce": {"height": 0.5, "count": 8, "squash": 0.28} }   // rebonds de dessin animé
```

Avant `start` l'objet tient la pose de départ, après `end` celle d'arrivée. `bounce` doit être
dans la **même piste** que le déplacement (une piste `bounce` seule rebondit sur place).

**Bande-son** : les bruitages synthétisés du moteur (`jump pickup win lose hit defeat wave ally wake`)
et les notes de **tube frappé** (`"A4"`, `"C#3"`) sont mixés hors-ligne à leur instant
exact. Aucune musique ni voix : pour une voix off, mixer un fichier avec `ffmpeg` après coup.

## Écrire un épisode — la boucle de travail

1. `film --dump hameau | grep -i mouton` → trouver les noms d'objets et leurs clips.
2. Écrire les plans avec des caméras approximatives.
3. `film ep.json --scale 0.5 --sheet s.png` → regarder la planche, corriger les cadrages.
4. `film ep.json` pour le rendu final.

## Limites connues

- Pas de collision caméra, pas de coupe automatique : les cadrages se règlent à la main.
- Le trait d'encre est un filtre d'image (pas de passe de profondeur) : il suit aussi les
  textures contrastées ; ajuster `edge_threshold` (plus haut = moins de traits).
- Pas d'animation de bouche ni de voix : les répliques sont des sous-titres.
- Les modèles glTF n'ont que les clips de leur fichier ; un objet sans clip bouge via `tracks` seulement.
- Le rendu nécessite un GPU (Metal/Vulkan) : pas de rendu en CI Linux sans GPU.

## Architecture

`src/film/` : `model.rs` (format JSON), `mod.rs` (`Director` : caméra, pistes, boucle de plan),
`fx.rs` (réduction, look dessin animé, texte, cartons, fondus — tout CPU), `audio.rs` (mixage).
`src/bin/film.rs` : CLI + `ffmpeg`. Passerelles ajoutées au moteur : `AppState::film_advance_animations`,
`AppState::film_settle_imports`, `pilot::run_request`, `runtime::sfx::{sfx_wav_by_name, tube_wav_for}`.
