# Audit du mode film — 14 décembre 2026

Périmètre : `src/film/*`, `src/bin/film.rs`, `Renderer::new_headless_hq`, `episodes/hameau_ep1.json`,
`docs/FILM.md` (état non commité, au-dessus de `97a7522`).

Méthode : chaque point ci-dessous a été **vérifié par l'expérience** (commande + résultat), pas seulement lu.

## Ce qui est sain (vérifié)

| Contrôle | Résultat |
|---|---|
| `cargo test --all-targets` | 1123 tests lib + suites d'intégration : 0 échec |
| `cargo clippy --all-targets -- -D warnings` | 0 avertissement |
| Goldens éditeur (`new_headless` inchangé) | 9/9 |
| `--still N@t` vs image du rendu complet | **identique au pixel** (4 plans testés, diff 0,0) |
| Déterminisme (shutter 0, msaa) | identique d'un rendu à l'autre |
| Coût de l'anti-obstruction | nul (46 s avec, 46 s sans, 735 images) |
| Lua dans `requests` | **sandboxé** : `os.execute`/`io.open` indisponibles (réseau/commandes impossibles) |
| Validation `fps`, `duration`, son inconnu | messages clairs |

## Constats

### M1 — Un épisode n'est pas inerte : `requests` peut écrire des fichiers (moyen) — ✅ corrigé le 14/12 (liste blanche `ALLOWED_REQUESTS`, vérifiée au chargement et à l'exécution ; `scene_cmd`/`net`/`screenshot`/`auth` refusés ; sonde d'attaque rejouée : plus aucun fichier écrit)
`requests` relaie des commandes brutes du pont `pilot`. Le Lua est sandboxé, mais `scene_cmd`
`op: save` **écrit un fichier à un chemin choisi par l'épisode** (testé : 4962 octets écrits hors du
dossier du projet). Même famille : chargement de scène arbitraire. Un épisode JSON téléchargé /
partagé se comporte donc comme un script, pas comme des données.
*Correction* : liste blanche de commandes dans `film` (lua, set, anim…), refus de `save`/`open`/chemins ;
sinon, au minimum, un avertissement dans `FILM.md` et sur stderr quand `requests` est présent.

### M2 — Dimensions : une configuration « valide » plante ou échoue obscurément (moyen) — ✅ corrigé le 14/12
- `width 7680 × height 4320 × supersample 4` passe `validate()` puis **panique** dans wgpu
  (`Dimension X value 30720 exceeds the limit of 16384`).
- Largeur impaire (641×361) : ffmpeg refuse (yuv420p) et le seul message est
  `ffmpeg a fermé son entrée : Broken pipe`.
*Correction* : valider `width*supersample ≤ 16384` (ou la limite réelle du device), imposer des
dimensions paires, et remonter la vraie erreur de ffmpeg (stderr capturé).

### M3 — Fautes de frappe silencieuses dans le JSON (moyen, piège d'auteur) — ✅ corrigé le 14/12
`"form"` au lieu de `"from"` et `"captons"` au lieu de `"captions"` sont acceptés sans rien dire :
le plan se rend sans la caméra / sans les sous-titres, et l'auteur cherche pendant longtemps.
*Correction* : `#[serde(deny_unknown_fields)]` sur les structures de `model.rs` (vérifier l'effet
sur les champs `flatten`/défauts), ou à défaut un avertissement listant les clés inconnues.

### L1 — Anti-obstruction : limites connues, partiellement non testées (faible) — ✅ corrigé le 14/12
- Un seul rayon (axe optique) contre des boîtes englobantes : un pavillon ouvert compte comme plein,
  un obstacle qui n'entre dans le champ que sur le côté n'est pas vu, les objets fins sont ignorés
  (d'où le masquage manuel des tournesols/arche dans le JSON).
- La recherche de lacet va jusqu'à ±180° par pas de 12° : dans un décor très encombré, la caméra peut
  **tourner autour de la cible à 4°/image (≈120°/s)** et changer de côté en cours de plan. Non
  observé sur le pilote, mais pas de garde-fou.
- Seule `occlusion_limit` a un test unitaire ; la logique de contournement (lacet, glissement,
  relâchement) n'en a pas.
*Correction* : test unitaire du contournement (boîte devant la caméra → lacet ≠ 0, continuité entre
deux appels), option `max_orbit` (degrés) pour borner le contournement.

> **Correctif L1.** Logique extraite dans `avoid_obstacles` (fonction pure, 6 tests dont 2 vérifiés par
> mutation), option `camera.max_orbit` (75° par défaut, validée 0–180), glissement proportionnel au temps
> (45°/s) donc indépendant du nombre de sous-images, contournement figé pendant le flou de mouvement,
> couloir de 3 rayons. Constaté en rejouant le pilote : l'ancienne version produisait une **double
> exposition** (plans « Pip se promène » et « La poursuite ») quand le contournement changeait pendant
> l'obturation ; corrigé. Reste connu : aucune anticipation (un personnage qui passe derrière un décor
> peut disparaître ~0,3 s).

### L2 — Aucune garde de non-régression sur le rendu du film (faible) — ✅ corrigé le 14/12
Les goldens ne couvrent que l'éditeur ; `fx::apply_look` a des tests unitaires, mais un changement
du renderer HQ ou du look peut dégrader tous les épisodes sans alerte.
*Correction* : un golden du plan « Rattrapé » à 320×180, msaa 1, shutter 0 (tolérance faible).

> **Correctif L2.** `tests/golden_film.rs` : un plan de bout en bout (décor construit dans le test,
> caméra derrière un mur → anti-obstruction, flou de mouvement, look dessin animé) comparé à
> `tests/golden/film_avoid.png` (320×180, tolérance 12/canal, 1 % de pixels), plus deux garde-fous :
> déterminisme (deux rendus identiques) et « l'anti-obstruction change l'image » (>20 %). Sensibilité
> mesurée en cassant le look : levels 5→3 = 53 % de pixels, saturation = 8,8 %, vignette = 6 %,
> contours = 4,1 % → tous détectés ; la netteté (0,00 %) ne l'est pas (couverte par les tests de `fx`).
> Sautés sans GPU ; exécutés par le job CI « goldens » (`--test golden_film` ajouté).

### L3 — Hygiène (corrigé pendant l'audit)
`cargo fmt --all --check` échouait sur 6 blocs (`bin/film.rs`, `fx.rs`, `mod.rs`) → **le job CI
`cargo fmt --all --check` aurait été rouge**. Corrigé (`cargo fmt --all`, seuls les fichiers film
touchés, tests toujours verts).

### Écart découvert pendant la correction — ✅ corrigé
`docs/FILM.md` annonçait `-crf 15 -tune animation` alors que le code encodait en `-crf 17 -preset medium`
(l'édition n'avait jamais été appliquée). Code aligné sur la doc (`-crf 15 -preset slow -tune animation`,
22 Mo pour le pilote).

### Correctifs M2/M3 (détail)
- `validate()` : `width`/`height` pairs, `width×supersample` et `height×supersample` ≤ 16384 (`MAX_RENDER_DIM`).
- `film` : stderr de ffmpeg écrit dans un fichier journal ; en cas d'échec les 6 dernières lignes sont citées
  (« Unable to choose an output format… » au lieu de « Broken pipe »), journal supprimé ensuite.
- `deny_unknown_fields` sur les 13 structures de `model.rs` : « unknown field `form`, expected one of `from`, `to`… ».
- 3 tests ajoutés (clés inconnues, dimensions, épisode pilote toujours valide) : 24 tests film.

### I1 — Vérifications restantes (partiellement faites le 14/12)
- **`cargo audit` / `ab_glyph` : ✅ rien à signaler.** `ab_glyph 0.2.32` et `owned_ttf_parser 0.25.1` étaient
  **déjà dans `Cargo.lock` avant le mode film** (dépendances transitives d'egui/epaint) : seule une entrée
  « dépendance directe » a été ajoutée. Aucun avis RustSec sur `ab_glyph` ; `owned_ttf_parser 0.25.1` est
  signalé *yanked* (avertissement, pré-existant, hors de notre contrôle).
- **✅ Corrigé le 14/12 — `cargo update` compatible semver (8 entrées de `Cargo.lock`, `Cargo.toml` inchangé) :** `serde_json` 1.0.157, `url` 2.5.9, `rustls-webpki` 0.103.17, `webpki-roots` 1.0.12, `zstd` 0.13.6, `zstd-safe` 7.4.2, `zstd-sys` 2.2.0, `form_urlencoded` 1.2.3. `cargo audit` : **0 vulnérabilité, code de sortie 0** (il reste 17 avertissements tolérés : `heapless`, `rustix`, `tokio` *unsound*, 6 crates *yanked*). Vérifié : 1191 tests, clippy `-D warnings`, builds iOS/Android/wasm32, `net_tests`, rendu du pilote identique au pixel.
- **Constat initial (avant correction) : `cargo audit` était rouge pour d'autres raisons (pré-existantes, sans lien avec le film) :**
  10 vulnérabilités — `rustls-webpki 0.103.15` (0382), `serde_json 1.0.151` (0650, 0649, 0659), `url 2.5.8`
  (0592), `webpki-roots 1.0.9` (0381), `zstd 0.13.3` (0391), `zstd-safe 7.2.4` (0403, 0398), `zstd-sys 2.0.16`
  (0410) — toutes corrigées par une mise à jour **compatible semver** (ex. `cargo update -p zstd` →
  0.13.6 / zstd-safe 7.4.2 / zstd-sys 2.2.0 ; serde_json ≥ 1.0.157 ; url ≥ 2.5.9 ; rustls-webpki ≥ 0.103.16 ;
  webpki-roots ≥ 1.0.10). Le job CI `audit` est bloquant : il échoue tant que `Cargo.lock` n'est pas mis à jour.
  Lien avec le film : `serde_json` parse les épisodes (RUSTSEC-2026-0650 : dépassement de pile sur entrée non
  fiable) — à corriger en priorité.
- **Build mobile : ✅** `cargo check --lib` passe pour `aarch64-apple-ios`, `aarch64-linux-android` (NDK 28.2) et
  `wasm32-unknown-unknown` ; aucun avertissement ne vient des crochets du film (le module et la dépendance
  `ab_glyph` sont bien exclus de ces cibles par `cfg`).
- **Windows / Linux : non vérifié** (police système avec repli sur celle d'egui, chemin de `ffmpeg`).
  Le job CI Linux compile le binaire `film` mais ne l'exécute pas.

## État du dépôt
7 fichiers modifiés, **non commités** (qualité + caméra + épisode + doc). Rien n'est poussé.

## Plan proposé (par ordre)
1. Commiter l'état actuel (déjà vert : fmt, clippy, tests).
2. ~~M2~~, ~~M3~~, ~~M1~~ — faits le 14/12.
3. ~~L1~~, ~~L2~~ faits le 14/12. Reste : vérification Windows/Linux (voir I1).
