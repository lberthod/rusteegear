use super::*;

/// Réserves d'objets affichables : le **nombre** de soldats, d'ennemis ou de
/// tirs est un compteur Lua sans limite (une armée de 360 est possible), mais
/// seuls ces nombres d'objets sont dessinés — un compteur HUD donne le chiffre
/// réel, comme dans les « crowd runners » mobiles. Chaque objet d'une réserve
/// porte un script de trois lignes qui recopie sa case de la table `CR`.
pub(crate) const CROWD_SOLDIERS: usize = 60;
pub(crate) const CROWD_ENEMIES: usize = 70;
const CROWD_SHOTS: usize = 16;

/// Porte : (opération `+` / `x` / `-`, valeur).
pub(crate) type Gate = (char, u32);

/// Rangées de portes : (profondeur z, porte gauche, porte droite), chaque porte
/// = (opération `+` / `x` / `-`, valeur). On part d'un soldat ; le meilleur
/// chemin (+4, x3, x2, x2, x3, x2) donne 360 soldats — le x2 d'entrée est un
/// piège (2 < 5) — et les malus (−8, −20) font tomber sous la barre qui permet
/// de franchir la horde.
pub(crate) const CROWD_ROWS: [(f32, Gate, Gate); 6] = [
    (-20.0, ('+', 4), ('x', 2)),
    (-42.0, ('x', 3), ('+', 6)),
    (-64.0, ('-', 8), ('x', 2)),
    (-86.0, ('+', 25), ('x', 2)),
    (-108.0, ('x', 3), ('-', 20)),
    (-130.0, ('+', 40), ('x', 2)),
];
/// Effectif de la horde rouge et profondeur de son premier rang.
const CROWD_HORDE: u32 = 300;
const CROWD_HORDE_Z: f32 = -160.0;
/// Points de vie et position de départ du boss.
const CROWD_BOSS_HP: u32 = 600;
const CROWD_BOSS_Z: f32 = -185.0;

/// Script du **Chef** (premier objet scripté, donc exécuté avant les autres à
/// chaque pas, et suivi par la caméra) : toute la partie vit dans la table
/// globale `CR`, que les objets des réserves recopient. `time` qui recule
/// (relance, nouveau Play) remet la partie à zéro.
const CHIEF_SCRIPT: &str = r#"
local SOL, ENE, PROJ = %SOL%, %ENE%, %PROJ%
local ROWS = { %ROWS% }
local HORDE, HORDE_Z = %HORDE%, %HORDE_Z%
local BOSS_HP, BOSS_Z = %BOSS_HP%, %BOSS_Z%
local SPEED, HALF = 7.0, 2.3

local function clamp(v, a, b) return math.max(a, math.min(b, v)) end

local C = CR
if C == nil or time < C.t then
  C = {t = 0, n = 1, ax = 0, az = 0, row = 1, e = HORDE, ez = HORDE_Z,
       hp = BOSS_HP, bz = BOSS_Z, hit = -1, state = "course",
       ka = 0, kc = 0, kb = 0, shot = 0, fin = 0, gain_t = -9, moving = true,
       sol = {}, ene = {}, proj = {}, last = {}}
  for i = 1, SOL do C.sol[i] = {on = false, x = 0, y = 0, z = 0} end
  for i = 1, ENE do C.ene[i] = {on = false, x = 0, y = 0, z = 0} end
  for i = 1, PROJ do C.proj[i] = {on = false, x = 0, y = 0, z = 0, tx = 0, ty = 0, tz = 0} end
  CR = C
  hud_text("msg", "")
  hud_text("gain", "")
end
C.t = time

local function show(id, text)
  if C.last[id] ~= text then C.last[id] = text; hud_text(id, text) end
end

local function apply(op, v)
  if op == "+" then C.n = C.n + v; sfx("pickup")
  elseif op == "x" then C.n = C.n * v; sfx("ally")
  else C.n = math.max(0, C.n - v); sfx("hit") end
  show("gain", op .. v)
  C.gain_t = time
end

if C.state == "course" then
  local steer = clamp(input.jx + tilt.x, -1, 1)
  C.ax = clamp(C.ax + steer * 9 * dt, -HALF, HALF)

  -- Front adverse : premier rang de la horde, puis le ventre du boss.
  local front = nil
  if C.e > 0 then front = C.ez elseif C.hp > 0 then front = C.bz + 1.6 end
  local gap = front and (C.az - front) or 999
  local contact = gap < 1.4
  C.moving = not contact
  if C.moving then C.az = C.az - SPEED * dt end

  local r = ROWS[C.row]
  if r and C.az <= r[1] then
    if C.ax < 0 then apply(r[2], r[3]) else apply(r[4], r[5]) end
    C.row = C.row + 1
  end

  -- La horde charge quand l'armée approche, le boss marche à sa rencontre.
  if C.e > 0 and gap < 32 then C.ez = math.min(C.ez + 4 * dt, C.az - 1.2) end
  if C.e <= 0 and C.hp > 0 and gap < 26 then C.bz = math.min(C.bz + 1.8 * dt, C.az - 2.6) end

  -- Tir automatique à portée : plus l'armée est grande, plus il fait mal.
  if front and gap < 20 and C.n >= 1 then
    if C.e > 0 then
      C.ka = C.ka + (2 + C.n * 0.5) * dt
      local k = math.floor(C.ka)
      if k > 0 then C.ka = C.ka - k; C.e = math.max(0, C.e - k) end
    else
      C.hp = math.max(0, C.hp - (3 + C.n * 0.6) * dt)
      C.hit = time
    end
    C.shot = C.shot + dt
    if C.shot > 0.05 then
      C.shot = 0
      for i = 1, PROJ do
        local p = C.proj[i]
        if not p.on then
          local s = C.sol[math.random(1, math.max(1, math.min(C.n, SOL)))]
          p.on = true; p.x = s.x; p.y = 0.9; p.z = s.z
          if C.e > 0 then
            p.tx = (math.random() - 0.5) * 6; p.ty = 0.5; p.tz = front - math.random() * 2
          else
            p.tx = (math.random() - 0.5) * 1.6; p.ty = 1.5 + math.random() * 2; p.tz = front
          end
          break
        end
      end
    end
  end

  -- Mêlée : un soldat tombe pour chaque ennemi ; le boss écrase par poignées.
  if contact then
    if C.e > 0 then
      C.kc = C.kc + 30 * dt
      local k = math.floor(C.kc)
      if k > 0 then
        C.kc = C.kc - k
        k = math.min(k, C.n, C.e)
        C.n = C.n - k; C.e = C.e - k
      end
    elseif C.hp > 0 then
      C.kb = C.kb + 14 * dt
      local k = math.floor(C.kb)
      if k > 0 then C.kb = C.kb - k; C.n = math.max(0, C.n - k); shake(0.25) end
    end
  end

  if C.n <= 0 then
    C.state = "defaite"; C.fin = time; sfx("defeat")
    show("msg", "DÉFAITE")
  elseif C.hp <= 0 then
    C.state = "victoire"; C.fin = time; sfx("win"); shake(0.6)
    show("msg", "VICTOIRE !")
  end
elseif C.fin > 0 and time - C.fin > 4 then
  C.fin = 0
  restart()
end

-- Projectiles en vol.
for i = 1, PROJ do
  local p = C.proj[i]
  if p.on then
    local dx, dy, dz = p.tx - p.x, p.ty - p.y, p.tz - p.z
    local d = math.sqrt(dx * dx + dy * dy + dz * dz)
    local step = 30 * dt
    if d <= step then p.on = false
    else p.x = p.x + dx / d * step; p.y = p.y + dy / d * step; p.z = p.z + dz / d * step end
  end
end

-- Formation de l'armée : spirale de tournesol autour du centre (ax, az).
local shown = math.min(C.n, SOL)
for i = 1, SOL do
  local s = C.sol[i]
  local rr = 0.38 * math.sqrt(i - 1)
  local a = i * 2.39996
  s.on = i <= shown
  s.x = clamp(C.ax + rr * math.cos(a), -3.9, 3.9)
  s.z = C.az + rr * math.sin(a) * 0.9
  s.y = 0.45 + (C.moving and math.abs(math.sin(time * 12 + i)) * 0.12 or 0)
end

-- Horde : bloc de 10 de front qui piétine sur place.
local eshown = math.min(C.e, ENE)
for i = 1, ENE do
  local s = C.ene[i]
  local col = (i - 1) % 10
  local row = math.floor((i - 1) / 10)
  s.on = i <= eshown
  s.x = -3.15 + col * 0.7
  s.z = C.ez - row * 0.7 - (col % 2) * 0.2
  s.y = 0.45 + math.abs(math.sin(time * 9 + i * 0.7)) * 0.1
end

obj.x = 0
obj.z = C.az - 5

show("armee", math.floor(C.n) .. (C.n > 1 and " soldats" or " soldat"))
if C.e > 0 then show("horde", "Horde : " .. C.e)
elseif C.hp > 0 then show("horde", "Boss : " .. math.ceil(C.hp))
else show("horde", "") end
if C.gain_t > 0 and time - C.gain_t > 1 then C.gain_t = -9; show("gain", "") end
"#;

/// Script d'un objet de réserve : recopie sa case `CR.<table>[id]`.
fn pool_script(table: &str, id: usize) -> String {
    format!(
        "local s = CR and CR.{table}[{id}]\n\
         if s then obj.visible = s.on; obj.x = s.x; obj.y = s.y; obj.z = s.z end\n"
    )
}

/// Script d'une partie du boss, décalée de `(ox, oy, oz)` par rapport à lui :
/// le corps entier sautille quand il marche et clignote sous les tirs.
fn boss_part_script(ox: f32, oy: f32, oz: f32) -> String {
    format!(
        "local C = CR\n\
         if C then\n\
         \x20 obj.visible = C.hp > 0\n\
         \x20 obj.x = {ox}\n\
         \x20 obj.y = {oy} + math.abs(math.sin(time * 4)) * 0.2\n\
         \x20 obj.z = C.bz + {oz}\n\
         \x20 obj.emissive = (time - C.hit < 0.1 and math.floor(time * 20) % 2 == 0) and 0.35 or 0\n\
         end\n"
    )
}

/// Barre de vie du boss : largeur proportionnelle aux PV restants, calée à gauche.
fn boss_bar_script(width: f32) -> String {
    format!(
        "local C = CR\n\
         if C then\n\
         \x20 obj.visible = C.hp > 0\n\
         \x20 obj.sx = math.max(0.001, {width} * C.hp / {CROWD_BOSS_HP})\n\
         \x20 obj.x = -{half} + obj.sx / 2\n\
         \x20 obj.z = C.bz + 0.06\n\
         end\n",
        half = width / 2.0
    )
}

/// Couleur d'objet qui donne `rgb` à l'écran : les primitives portent une
/// couleur de sommet par défaut (cube orangé, capsule verdâtre… cf.
/// `MeshKind::mesh_data`) multipliée par `SceneObject::color`.
fn tint(mesh: MeshKind, rgb: [f32; 3]) -> [f32; 3] {
    let base = mesh.mesh_data().vertices[0].color;
    [rgb[0] / base[0], rgb[1] / base[1], rgb[2] / base[2]]
}

/// Segments (centre x, centre y, largeur, hauteur, rotation z) d'un caractère
/// d'afficheur 7 segments de 0,6 × 1, centré sur l'origine — chiffres des
/// portes construits en cubes, sans texte 3D dans le moteur.
fn glyph(ch: char) -> Vec<(f32, f32, f32, f32, f32)> {
    let (w, t) = (0.6, 0.14);
    let seg = |s: char| match s {
        'a' => (0.0, 0.5 - t / 2.0, w, t, 0.0),
        'd' => (0.0, -0.5 + t / 2.0, w, t, 0.0),
        'g' => (0.0, 0.0, w, t, 0.0),
        'f' => (-w / 2.0 + t / 2.0, 0.25, t, 0.5, 0.0),
        'b' => (w / 2.0 - t / 2.0, 0.25, t, 0.5, 0.0),
        'e' => (-w / 2.0 + t / 2.0, -0.25, t, 0.5, 0.0),
        _ => (w / 2.0 - t / 2.0, -0.25, t, 0.5, 0.0),
    };
    let segs = match ch {
        '0' => "abcdef",
        '1' => "bc",
        '2' => "abged",
        '3' => "abgcd",
        '4' => "fgbc",
        '5' => "afgcd",
        '6' => "afgedc",
        '7' => "abc",
        '8' => "abcdefg",
        '9' => "abcdfg",
        '+' => return vec![(0.0, 0.0, w, t, 0.0), (0.0, 0.0, t, w, 0.0)],
        '-' => return vec![(0.0, 0.0, w, t, 0.0)],
        _ => {
            let r = std::f32::consts::FRAC_PI_4;
            return vec![(0.0, 0.0, w * 1.1, t, r), (0.0, 0.0, w * 1.1, t, -r)];
        }
    };
    segs.chars().map(seg).collect()
}

/// Une porte : panneau coloré (bleu = bonus, rouge = malus), deux poteaux et
/// son libellé en segments blancs sur la face tournée vers la caméra.
fn push_gate(objects: &mut Vec<SceneObject>, x: f32, z: f32, (op, v): (char, u32)) {
    let good = op != '-';
    let mut panel = demo_obj(
        &format!("Porte {op}{v}"),
        MeshKind::Cube,
        Vec3::new(x, 1.3, z),
    );
    panel.transform = panel.transform.with_scale(Vec3::new(3.4, 1.6, 0.2));
    panel.color = tint(
        MeshKind::Cube,
        if good {
            [0.02, 0.2, 1.0]
        } else {
            [1.0, 0.03, 0.03]
        },
    );
    panel.emissive = 0.6;
    objects.push(panel);
    for dx in [-1.8, 1.8] {
        let mut post = demo_obj("Poteau", MeshKind::Cube, Vec3::new(x + dx, 1.1, z));
        post.transform = post.transform.with_scale(Vec3::new(0.22, 2.2, 0.3));
        post.color = tint(MeshKind::Cube, [0.45, 0.32, 0.2]);
        objects.push(post);
    }
    let label: Vec<char> = format!("{op}{v}").chars().collect();
    let (scale, cell, gap) = (1.1, 0.6, 0.2);
    let width = label.len() as f32 * cell + (label.len() - 1) as f32 * gap;
    for (i, &ch) in label.iter().enumerate() {
        let cx = x + (-width / 2.0 + cell / 2.0 + i as f32 * (cell + gap)) * scale;
        for (sx, sy, w, h, rot) in glyph(ch) {
            let mut s = demo_obj(
                "Segment",
                MeshKind::Cube,
                Vec3::new(cx + sx * scale, 1.3 + sy * scale, z + 0.13),
            );
            s.transform.rotation = glam::Quat::from_rotation_z(rot);
            s.transform = s
                .transform
                .with_scale(Vec3::new(w * scale, h * scale, 0.05));
            s.color = tint(MeshKind::Cube, [1.0, 1.0, 1.0]);
            s.emissive = 0.6;
            objects.push(s);
        }
    }
}

impl Scene {
    /// Démo **Crowd runner** (à la *Top Lords*) : l'armée avance seule sur un
    /// pont, ← → choisit la porte de chaque rangée (+, ×, −), puis elle tire sur
    /// une horde rouge de 300 et affronte un boss. Logique entière en Lua dans le
    /// script du Chef (cf. `CHIEF_SCRIPT`) ; aucun corps physique.
    pub fn crowd_demo() -> Self {
        let mut objects = Vec::new();

        let rows = CROWD_ROWS
            .iter()
            .map(|(z, (lo, lv), (ro, rv))| format!("{{{z:.1}, \"{lo}\", {lv}, \"{ro}\", {rv}}}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut chef = demo_obj("Chef", MeshKind::Sphere, Vec3::new(0.0, 0.0, -5.0));
        chef.transform = chef.transform.with_scale(Vec3::splat(0.01));
        chef.script = CHIEF_SCRIPT
            .replace("%SOL%", &CROWD_SOLDIERS.to_string())
            .replace("%ENE%", &CROWD_ENEMIES.to_string())
            .replace("%PROJ%", &CROWD_SHOTS.to_string())
            .replace("%ROWS%", &rows)
            .replace("%HORDE%", &CROWD_HORDE.to_string())
            .replace("%HORDE_Z%", &format!("{CROWD_HORDE_Z:.1}"))
            .replace("%BOSS_HP%", &CROWD_BOSS_HP.to_string())
            .replace("%BOSS_Z%", &format!("{CROWD_BOSS_Z:.1}"));
        objects.push(chef);

        let mut sol = demo_obj("Pont", MeshKind::Cube, Vec3::new(0.0, -0.25, -95.0));
        sol.transform = sol.transform.with_scale(Vec3::new(8.6, 0.5, 220.0));
        sol.color = tint(MeshKind::Cube, [0.42, 0.42, 0.46]);
        sol.roughness = 0.9;
        objects.push(sol);
        for x in [-4.6, 4.6] {
            let mut mur = demo_obj("Parapet", MeshKind::Cube, Vec3::new(x, 0.3, -95.0));
            mur.transform = mur.transform.with_scale(Vec3::new(0.6, 1.1, 220.0));
            mur.color = tint(MeshKind::Cube, [0.25, 0.25, 0.3]);
            objects.push(mur);
        }
        let mut mer = demo_obj("Mer", MeshKind::Plane, Vec3::new(0.0, -3.0, -95.0));
        mer.transform = mer.transform.with_scale(Vec3::new(160.0, 1.0, 320.0));
        mer.color = tint(MeshKind::Plane, [0.12, 0.42, 0.7]);
        mer.metallic = 0.3;
        mer.roughness = 0.15;
        objects.push(mer);

        for &(z, left, right) in &CROWD_ROWS {
            push_gate(&mut objects, -1.9, z, left);
            push_gate(&mut objects, 1.9, z, right);
        }

        for i in 1..=CROWD_SOLDIERS {
            let mut s = demo_obj(
                &format!("Soldat {i}"),
                MeshKind::Capsule,
                Vec3::new(0.0, 0.45, 0.0),
            );
            s.transform = s.transform.with_scale(Vec3::new(0.7, 0.75, 0.7));
            s.color = tint(MeshKind::Capsule, [0.02, 0.12, 0.9]);
            s.metallic = 0.3;
            s.roughness = 0.4;
            s.visible = i == 1;
            s.script = pool_script("sol", i);
            objects.push(s);
        }
        for i in 1..=CROWD_ENEMIES {
            let (col, row) = ((i - 1) % 10, (i - 1) / 10);
            let pos = Vec3::new(
                -3.15 + col as f32 * 0.7,
                0.45,
                CROWD_HORDE_Z - row as f32 * 0.7,
            );
            let mut e = demo_obj(&format!("Ennemi {i}"), MeshKind::Capsule, pos);
            e.transform = e.transform.with_scale(Vec3::new(0.7, 0.75, 0.7));
            e.color = tint(MeshKind::Capsule, [0.85, 0.02, 0.02]);
            e.script = pool_script("ene", i);
            objects.push(e);
        }
        for i in 1..=CROWD_SHOTS {
            let mut p = demo_obj(&format!("Tir {i}"), MeshKind::Sphere, Vec3::ZERO);
            p.transform = p.transform.with_scale(Vec3::new(0.18, 0.18, 0.6));
            p.color = tint(MeshKind::Sphere, [1.0, 0.85, 0.2]);
            p.emissive = 3.0;
            p.visible = false;
            p.script = pool_script("proj", i);
            objects.push(p);
        }

        // Boss : ogre rouge en primitives, PV en barre au-dessus de la tête.
        let boss_parts: [(&str, MeshKind, Vec3, Vec3, [f32; 3]); 6] = [
            (
                "Boss corps",
                MeshKind::Capsule,
                Vec3::new(0.0, 1.9, 0.0),
                Vec3::new(3.0, 2.6, 2.4),
                [0.75, 0.05, 0.04],
            ),
            (
                "Boss tête",
                MeshKind::Sphere,
                Vec3::new(0.0, 3.9, 0.2),
                Vec3::splat(1.5),
                [0.85, 0.5, 0.42],
            ),
            (
                "Boss bras G",
                MeshKind::Capsule,
                Vec3::new(-1.9, 2.0, 0.2),
                Vec3::new(1.0, 1.9, 1.0),
                [0.85, 0.5, 0.42],
            ),
            (
                "Boss bras D",
                MeshKind::Capsule,
                Vec3::new(1.9, 2.0, 0.2),
                Vec3::new(1.0, 1.9, 1.0),
                [0.85, 0.5, 0.42],
            ),
            (
                "Boss ceinture",
                MeshKind::Cube,
                Vec3::new(0.0, 1.4, 0.0),
                Vec3::new(2.9, 0.35, 2.3),
                [0.25, 0.18, 0.12],
            ),
            (
                "Boss casque",
                MeshKind::Cylinder,
                Vec3::new(0.0, 4.55, 0.2),
                Vec3::new(1.2, 0.35, 1.2),
                [0.6, 0.6, 0.65],
            ),
        ];
        for (name, mesh, off, scale, color) in boss_parts {
            let mut p = demo_obj(name, mesh, off + Vec3::new(0.0, 0.0, CROWD_BOSS_Z));
            p.transform = p.transform.with_scale(scale);
            p.color = tint(mesh, color);
            p.script = boss_part_script(off.x, off.y, off.z);
            objects.push(p);
        }
        let mut fond = demo_obj(
            "Boss PV fond",
            MeshKind::Cube,
            Vec3::new(0.0, 5.6, CROWD_BOSS_Z),
        );
        fond.transform = fond.transform.with_scale(Vec3::new(3.2, 0.32, 0.08));
        fond.color = tint(MeshKind::Cube, [0.1, 0.1, 0.1]);
        fond.script = boss_part_script(0.0, 5.6, 0.0);
        objects.push(fond);
        let mut barre = demo_obj(
            "Boss PV",
            MeshKind::Cube,
            Vec3::new(0.0, 5.6, CROWD_BOSS_Z + 0.06),
        );
        barre.transform = barre.transform.with_scale(Vec3::new(3.0, 0.22, 0.08));
        barre.color = tint(MeshKind::Cube, [1.0, 0.2, 0.15]);
        barre.emissive = 0.8;
        barre.script = boss_bar_script(3.0);
        objects.push(barre);

        let hud =
            |id: &str, anchor: HudAnchor, offset: [f32; 2], size: f32, content: &str| HudWidget {
                id: id.into(),
                anchor,
                offset,
                size: [0.0, size],
                kind: HudWidgetKind::Text {
                    content: content.into(),
                    binding: HudBinding::None,
                },
            };

        Scene {
            objects,
            camera_follow: true,
            game_camera: Some(GameCamera {
                target: [0.0, 0.0, -5.0],
                // Plongée marquée depuis l'arrière : le pont file vers le haut de
                // l'écran, les deux portes de chaque rangée côte à côte.
                yaw: 0.0,
                pitch: 0.95,
                distance: 20.0,
                ortho_height: 0.0,
                min_width: 13.0,
            }),
            light: Light {
                dir: [0.3, 1.0, 0.5],
                color: [1.0, 1.0, 1.0],
                ambient: 0.45,
            },
            sky: Sky {
                horizon_color: [0.55, 0.75, 0.95],
                zenith_color: [0.2, 0.45, 0.85],
                fog_color: [0.55, 0.75, 0.95],
                ..Sky::default()
            },
            mobile: MobileControls {
                joystick: true,
                ..Default::default()
            },
            hud_widgets: vec![
                hud("armee", HudAnchor::TopLeft, [30.0, 24.0], 40.0, ""),
                hud("horde", HudAnchor::TopLeft, [30.0, 78.0], 26.0, ""),
                hud("gain", HudAnchor::Center, [-40.0, 60.0], 54.0, ""),
                hud("msg", HudAnchor::Center, [-150.0, -90.0], 64.0, ""),
                hud(
                    "aide",
                    HudAnchor::BottomLeft,
                    [30.0, -50.0],
                    18.0,
                    "Flèches gauche/droite (ou joystick) : choisis ta porte",
                ),
            ],
            ..Default::default()
        }
    }
}
