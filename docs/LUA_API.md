# API Lua — référence de tout ce qu'un script peut lire et écrire

Un script vit **dans** l'objet (Inspecteur ▸ Script, ou la fenêtre 📝 Script).
Son corps entier est exécuté **du début à la fin, une fois par objet et par
pas de simulation** (dt fixe) tant que Play tourne : il n'y a **aucun callback
à définir** — pas de `update(dt)`, pas de `on_trigger()`. On lit des
drapeaux, on écrit des champs :

```lua
obj.ry = obj.ry + 45 * dt          -- tourne de 45°/s
if obj.triggered then emit("porte:ouvrir") end
if on_event("score:3") then obj:destroy() end
```

Les globales ci-dessous sont posées par `run_script` dans
[src/app/scripting.rs](../src/app/scripting.rs) (natif, Lua 5.4 via `mlua`)
et, à l'identique, par `run_script_web` dans
[src/app/scripting_web.rs](../src/app/scripting_web.rs) (web, Lua 5.1 via
`rilua`). Ce qui tient dans cette page tourne sur les cinq cibles ; les écarts
sont listés en fin de page. Pour ce qui relève du langage Lua lui-même (et non
du moteur) : [LUA_PORTABLE.md](LUA_PORTABLE.md).

## `obj` — l'objet qui porte le script

Champs **lus et réécrits** après chaque exécution : écrire dedans déplace,
tourne ou colore réellement l'objet.

| Champ | Type | Rôle |
| --- | --- | --- |
| `obj.x`, `obj.y`, `obj.z` | nombre (lecture/écriture) | Position dans le monde. Sur un objet `physics: "Kinematic"`, le déplacement écrit est résolu contre le monde (glisse le long des obstacles) ; en mode plateformer 2D (`Scene::platformer`), un tel objet est une **plateforme porteuse** : le joueur posé dessus est emporté de son déplacement (horizontal ou vertical), elle ne bute pas sur lui et ne subit pas la descente forcée. |
| `obj.rx`, `obj.ry`, `obj.rz` | nombre (lecture/écriture) | Rotation en **degrés** (`ry` = autour de l'axe vertical). Le round-trip lecture → écriture est stable : un yaw pur reste dans `ry`. |
| `obj.sx`, `obj.sy`, `obj.sz` | nombre (lecture/écriture) | Échelle. |
| `obj.r`, `obj.g`, `obj.b` | nombre 0..1 (lecture/écriture) | Couleur de l'objet. |
| `obj.anim` | chaîne (lecture/écriture) | Clip d'animation en cours ; `obj.anim = "run"` démarre un fondu vers ce clip. Sans effet sur un objet non animé. |
| `obj.emissive`, `obj.opacity` | nombres (lecture/écriture) | Émission (0..8) et opacité (0..1) de l'objet, réécrites après le script comme la couleur — halos qui pulsent, spectres qui s'estompent. |
| `obj.visible` | booléen (lecture/écriture) | Affiché **et** solide. `obj.visible = false` fait disparaître l'objet et coupe ses collisions sans reconstruire la physique (un saut en cours continue) ; `true` le fait revenir — réversible, contrairement à `obj:destroy()`. Pensé pour les pièges du mode plateformer 2D (`Scene::platformer`). |

Drapeaux **lecture seule**, posés par le moteur et remis à zéro à chaque pas :

| Champ | Vrai quand… |
| --- | --- |
| `obj.tapped` | l'objet vient d'être tapé/cliqué (une seule frame). |
| `obj.touch_started` | l'appui sur l'objet commence (une seule frame). |
| `obj.touching` | l'appui sur l'objet est maintenu (chaque frame). |
| `obj.touch_ended` | l'appui vient d'être relâché (une seule frame). |
| `obj.triggered` | le joueur est dans cette **🎯 Zone de déclenchement** (intersection des volumes, tant que ça dure). |
| `obj.exited` | le joueur **vient de sortir** de la zone (le pas où le contact cesse — pas « n'est pas dedans »). |
| `obj.hit` | un autre objet **commence** à toucher celui-ci (contact solide entre corps physiques — bille qui tombe sur un tube, caisse qui heurte un mur). Un seul pas par contact : une bille posée qui reste en place ne le redéclenche pas. Calculé seulement si un script de la scène lit `obj.hit` (coût nul sinon). |

Valeurs associées à `obj.hit` (lecture seule) : `obj.hit_speed` — vitesse
d'impact en m/s (composante normale de la vitesse relative, mesurée avant le
choc ; ~2,5 m/s pour une bille tombée de 40 cm) — et `obj.hit_names`, noms des
objets qui viennent de le toucher (table 1..n).

Méthode :

| Appel | Effet |
| --- | --- |
| `obj:destroy()` | Retire l'objet du jeu (il devient invisible et inactif, comme un monstre vaincu). Toujours avec `:` — c'est la forme qui marche partout. |

## Valeurs et tables globales

| Global | Type | Rôle |
| --- | --- | --- |
| `dt` | nombre | Durée du pas de simulation, en secondes (fixe). |
| `time` | nombre | Temps de jeu écoulé depuis le début du Play, en secondes. |
| `input.jx`, `input.jy` | nombre -1..1 | Axes du joystick virtuel (tactile) ou de son équivalent clavier. |
| `input.btn.<nom>` | `true` ou absent | Bouton tactile pressé (`if input.btn.B1 then … end`) ; un bouton non pressé est `nil`. |
| `tilt.x`, `tilt.y` | nombre -1..1 | Inclinaison gyroscope/accéléromètre (desktop : simulée aux flèches). |
| `pose.ok` | booléen | Une pose corporelle fraîche est disponible (page web de rééducation, caméra + MediaPipe — cf. [REEDUCATION.md](REEDUCATION.md)). Faux partout ailleurs, et 0,75 s après la dernière image. |
| `pose.<repère>` | table `{x, y, z, v}` | 13 repères nommés : `nose`, `shoulder_l/r`, `elbow_l/r`, `wrist_l/r`, `hip_l/r`, `knee_l/r`, `ankle_l/r`. `x`, `y` normalisés 0..1 sur l'image caméra (`y` vers le bas, image non miroir : la main droite est à `x < 0.5`), `z` profondeur relative, `v` visibilité 0..1. Zéros tant qu'aucune image n'a été reçue. |
| `hand.ok` | booléen | Au moins une main fraîche (page web de rééducation, MediaPipe Hand Landmarker). |
| `hand.left`, `hand.right` | table `{x, y, z}` ou absente | Main vue de ce côté : trois tableaux 1-based de 21 repères (1 poignet ; 2-5 pouce ; 6-9 index ; 10-13 majeur ; 14-17 annulaire ; 18-21 auriculaire, base → bout), mêmes coordonnées image que `pose`, `z` relatif au poignet. Le côté est décidé par la page (poignet du corps le plus proche). |
| `vr.active` | booléen | Vrai dans une session **VR** (APK Meta Quest, simulateur `quest_sim`) ; faux ailleurs — un même script marche partout. Table construite seulement si le script mentionne `vr`. |
| `vr.head` | table `{x, y, z, yaw}` ou absente | Tête du joueur en coordonnées **monde** (m) ; `yaw` = lacet du regard (rad, même convention que `obj.ry`). Absente hors VR. |
| `vr.left`, `vr.right` | table `{x, y, z, trigger, grip, a, b}` ou absente | Manette (poignée) en monde ; `trigger`/`grip` dans [0, 1] ; `a`/`b` = A/B à droite, X/Y à gauche. Absente si la manette n'est pas suivie. |
| `deaths` | nombre (lecture seule) | Morts de la partie en cours (mode plateformer 2D, réapparition instantanée) — survit aux relances automatiques, remis à 0 à l'entrée en Play. Permet à un piège de changer selon la tentative. |
| `save.get(clé)` | fonction → nombre ou `nil` | Lit une variable de sauvegarde. |
| `save.set(clé, valeur)` | fonction | Écrit une variable de sauvegarde (**nombres seulement**). Partagée entre tous les objets, conservée avant erreur, embarquée dans la sauvegarde de partie. Convention : les clés `ui_*` sont publiées à la page hôte web à chaque image (`window.__rusteegear_vars`), et une page peut écrire n'importe quelle clé par l'export `set_script_var` — cf. `docs/REEDUCATION.md`, « Page hôte ». Le moteur écrit lui-même `cam_visible_width` / `cam_visible_height` (cadre visible par la caméra de jeu au niveau de sa cible, unités monde) quand une scène `arcade_hud` a une caméra de jeu. |
| `debug.line(x1,y1,z1, x2,y2,z2, r,g,b)` | fonction | Trace un segment de débogage (couleur 0..1) visible une frame ; les appels s'accumulent. Remplace la bibliothèque `debug` standard de Lua. |

`coop` (0/1), `death_player` (1/2, 0 = aucun), `deaths_p1`, `deaths_p2` : coop locale à
deux du plateformer 2D (`Platformer2D::coop`) — mode actif, joueur mort en dernier,
morts par joueur. Le joueur 2 est l'objet dont `Controller::player_slot` vaut 1 ;
`teleport()` emmène les deux joueurs en coop.

`death_cause` (chaîne), `death_x`, `death_y` (nombres) : cause et position de la
dernière mort en mode plateformer 2D — nom de l'objet mortel touché, `chute`
(sous `kill_y`) ou `vie` (santé à zéro) ; vides tant qu'on n'est pas mort.

Un objet dont le `tag` vaut `conveyor:<v>` est un **tapis roulant** (plateformer
2D) : le joueur posé dessus est emporté de `v` u/s sur X (sable qui glisse,
tapis d'usine), en plus du déplacement de la plateforme s'il y en a un.

## Fonctions globales

| Fonction | Retour | Rôle |
| --- | --- | --- |
| `emit(nom)` | — | Émet un événement reçu par **tous** les scripts au pas **suivant** (l'ordre des objets ne compte donc jamais). |
| `on_event(nom)` | booléen | Vrai si l'événement `nom` a été reçu **ce pas**. |
| `spawn(prefab, x, y, z)` | — | Instancie un prefab (référence `asset-id://…`) à cette position, après la boucle des scripts. |
| `add_item(genre, n)` | — | Ajoute `n` objets au sac du joueur : `"potion"`, `"baie"`, `"cle"`, `"gemme"` (genre inconnu ignoré). |
| `find_tag(tag)` | table de `{x, y, z}` | Positions des objets visibles portant ce tag (instantané pris avant la boucle ; jamais de référence vivante). |
| `raycast(ox,oy,oz, dx,dy,dz, max [, masque])` | `{x, y, z, dist}` ou `nil` | Lance un rayon dans le monde physique ; `nil` si rien n'est touché ou hors Play. |
| `overlap_sphere(x,y,z, rayon [, masque])` | nombre | Compte les volumes de collision dans la sphère ; `0` hors Play. |
| `set_health(v)` | — | Fixe la barre de vie du HUD à `v` (0..1). |
| `damage(v)` | — | Retire `v` à la vie (cumulatif dans la frame, borné 0..1) — `damage(999)` pour une zone mortelle. |
| `sfx(nom)` | — | Joue un effet sonore synthétisé du moteur (`runtime::sfx`) : `jump`, `pickup`, `win`, `lose`, `hit`, `defeat`, `wave`, `ally`, `wake`. Appelé par chaque objet qui exécute le script : sur un objet à plusieurs parties, ne le déclencher que depuis le corps. |
| `tube(note, force)` | — | Instrument : joue une note de **tube frappé** (carillon de machine à billes, `runtime::sfx::play_tube`). `note` = nom anglo-saxon (`"A4"` = 440 Hz, `"C#3"`, `"Bb2"`) ou fréquence en Hz ; `force` 0..1 (1 par défaut) règle le volume. Usage type dans le script du tube : `if obj.hit then tube("E4", obj.hit_speed / 3) end`. Note inconnue → erreur de script. Démo : Démos › Carillon à billes. |
| `set_sky(hr, hg, hb, zr, zg, zb)` | — | Couleurs (linéaires) de l'horizon et du zénith de `Scene::sky` — un ciel par zone dans une scène unique (mode plateformer 2D). Le brouillard prend la couleur du zénith. |
| `set_light(i, x, y, z, r, g, b, intensité, portée)` | — | Lumière ponctuelle `i` (0..7) de `Scene::point_lights`, créée si besoin ; portée 0 = éteinte. Une scène unique peut ainsi éclairer chaque zone différemment (lampe qui suit le joueur, lave qui pulse…). |
| `set_ambient(a)` | — | Lumière ambiante de la scène (`Scene::light.ambient`, 0..2). |
| `set_fx(bloom, brouillard, r, g, b)` | — | Intensité du bloom, densité et couleur (linéaire) du brouillard (`Scene::sky`). |
| `gravity(s)` | — | Échelle de gravité du joueur (0,15..3), plateformer 2D ; remise à 1 à chaque mort. |
| `wind(x)` | — | Vent : vitesse X ajoutée au joueur **en l'air** (−12..12) ; remise à 0 à chaque mort. Déclenche aussi automatiquement une traînée de particules autour du joueur (Sprint 132, couplage automatique décrit sous `particles(...)`), sans rien à changer côté script. |
| `slow(f, s)` | — | Échelle de vitesse de course (0,2..2) pendant `s` secondes. |
| `set_camera(h)` | — | Hauteur orthographique de la caméra de jeu (6..30), 0 = celle de la scène. |
| `shake(f)` | — | Secousse de caméra (0..1), cumulée au maximum avec celle en cours. |
| `restart()` | — | Rejoue le niveau (même séquence qu'une mort, cause `abandon`). Dans une scène **sans joueur pilotable** (carillon à billes…), relance directement la scène, `save` remis à zéro. |
| `reverb(mix)` | — | Réverbération du bus SFX (0..1, transition 0,5 s) ; le dernier appel du pas l'emporte. |
| `vibrate(ms)` | — | Demande un retour haptique — **aujourd'hui seulement journalisé**, sur toutes les cibles. |
| `checkpoint(x, y, z)` | — | Point de réapparition du joueur après une mort en mode plateformer 2D (sinon : position de départ). Appliqué après la boucle des scripts ; le dernier appel du pas l'emporte. |
| *(mode plateformer 2D)* | — | Les scripts des objets sans contrôleur à plus de 48 unités du joueur (sur X) ne tournent pas, sauf ceux tagués `attached` (objets qui suivent le joueur par script). |
| `hud_text(id, texte)` | — | Remplace le contenu du widget HUD `Text` dont l'id est `id` (fenêtre 🧩 Widgets HUD) ; `""` l'efface. Survit aux réapparitions, effacé à l'entrée en Play. Vannes de mort, nom de niveau… |
| `bone(nom, dx, dy, dz)` | — | Impose la **direction monde** de l'os `nom` (joint du rig glTF de l'objet, ex. `UpperArm.L`) vers son premier enfant — retargeting d'une pose captée (`pose`/`hand`) sur un mesh skinné, par-dessus le clip en cours ; seule l'orientation change, pas la longueur. À rappeler à chaque pas : sans appel, l'os revient à son animation. Sans effet sur un mesh non skinné. |
| `vr.haptic(côté, intensité, durée)` | — | Fait vibrer la manette `"left"` ou `"right"` (intensité 0..1, durée en s, bornée à 2 s). Sans effet hors VR. Si le jeu vibre déjà (coup encaissé), la plus forte demande de l'image l'emporte. |
| `teleport(x, y, z)` | — | Déplace le joueur local (corps physique et caméra de suivi compris) — typiquement depuis la zone `trigger` d'une porte de sortie, pour enchaîner les niveaux d'une même scène. |
| `particles(rate, dx, dy, dz, spread, speed, size, r, g, b)` | — | Sprint 132 : active/met à jour l'émetteur de particules (`SceneObject::particle_emitter`) de l'objet qui appelle — billboards alpha-blend triés par distance. `rate` = particules/s (`0` désactive) ; `dx,dy,dz` = direction de base (pas besoin d'être normalisée) ; `spread` = demi-angle du cône (radians) ; `speed`/`size` = valeurs moyennes (le moteur tire ±30 % autour) ; `r,g,b` = couleur. Générique (pas spécifique au vent) : impact, fumée de torche, traînée de projectile… À rappeler chaque pas pour rester actif, comme `wind()`. N'écrase **jamais** un émetteur réglé dans l'inspecteur sur un objet par ailleurs scripté tant que ce script n'appelle pas `particles(...)` lui-même. |

## Événements émis par le moteur

Reçus par `on_event(...)` comme ceux d'`emit` :

| Nom | Quand |
| --- | --- |
| `score:<n>` | le score atteint `n` — un événement par valeur traversée (`score:1` puis `score:2` si deux pièces le même pas). |
| `hud:<action>` | un bouton du HUD (fenêtre 🧩 Widgets HUD) est cliqué. |
| `anim:<marqueur>` | un marqueur d'animation est franchi (ex. `anim:hit_open`) — reçu le pas même. |

## Ordre d'un pas de simulation

`time += dt` → animations (marqueurs `anim:*`) → calcul des zones touchées
(`triggered` / `exited`) → **scripts, objet après objet** → application de
`spawn`, `add_item`, `emit`, `vibrate`, `reverb`, vie du HUD → attaques →
physique. `obj:destroy()` s'applique dès le retour du script.

Bon à savoir :

- Une erreur Lua est journalisée (toast ⛔ et badge sur l'objet) et n'arrête
  pas les autres scripts ; les champs `obj.*` de l'objet fautif ne sont pas
  réécrits ce pas-là.
- Tous les scripts partagent la même instance Lua : une variable globale est
  visible par les autres objets et d'un pas à l'autre — préfère `local`, et
  `save.*` pour l'état voulu partagé.
- Le chunk est compilé une fois et mis en cache : modifier le script le
  recompile.

## Natif ↔ web : ce qui diffère

Les 25 globales ci-dessus existent avec les mêmes noms et arités sur les deux
interpréteurs, `raycast` et `overlap_sphere` compris. Les écarts réels :

| Sujet | Natif (`mlua`, Lua 5.4) | Web (`rilua`, Lua 5.1) |
| --- | --- | --- |
| Langage | Lua 5.4 complet (coroutines testées) | Lua 5.1 : pas de `goto`, `//`, opérateurs bit à bit, entiers — cf. [LUA_PORTABLE.md](LUA_PORTABLE.md) |
| Points d'arrêt de l'éditeur | Oui (arrête le script avant la ligne, pour ce pas) | Non (pas d'éditeur sur le web) |
| Messages d'erreur | Préfixés du nom de l'objet (`script de « Nom »:ligne`) | Message brut de l'interpréteur |
| `obj.destroy()` sans `:` | Erreur de type | Toléré — écris quand même `obj:destroy()` |
| Barre de vie | Affichée seulement si un script appelle `set_health`/`damage` | Toujours renseignée (1.0 par défaut) dès qu'un script tourne |
| `overlap_sphere` | Entier | Flottant (`tostring` peut différer) |
| Persistance de `save.*` | Fichier `user://save_<slot>.json` (`~/.motor3derust/save`) | Le temps de la session seulement (pas de dossier utilisateur dans le navigateur) |
| `spawn()` | Oui | Le dossier d'assets utilisateur n'existe pas : le prefab est introuvable et l'appel journalise une erreur |
| `hand.*` | Toujours `ok = false` (`AppState::set_hands` pour les tests) | `set_hand_landmarks`, `reeduc.html` seulement |
| `pose.*` | Toujours `ok = false` (aucune caméra branchée au moteur natif — un test peut pousser des repères via `AppState::set_pose`) | Renseignée par la page hôte (`set_pose_landmarks`), `reeduc.html` seulement |

Les quatre scripts d'[`examples/scripts/`](../examples/scripts/) sont exécutés
sur les deux interpréteurs à chaque `cargo test`
(`official_scripts_match_between_backends`) et leurs résultats comparés :
partir de l'un d'eux garantit la portabilité.
