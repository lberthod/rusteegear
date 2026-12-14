//! `film` — rend un épisode JSON en vidéo (mini-série / dessin animé) avec les scènes RusteeGear.
//!
//! ```text
//! cargo run --release --bin film -- episodes/pilote.json                 # → film_out/pilote.mp4
//! cargo run --release --bin film -- episodes/pilote.json --scale 0.5     # brouillon rapide
//! cargo run --release --bin film -- episodes/pilote.json --shot 2        # seulement le plan 2
//! cargo run --release --bin film -- episodes/pilote.json --still 2@1.5 /tmp/x.png   # une image
//! cargo run --release --bin film -- --dump hameau [filtre]               # lister les objets d'une démo/scène
//! ```
//! Format de l'épisode et tutoriel : `docs/FILM.md`. Nécessite `ffmpeg` pour produire le `.mp4`
//! (sans lui, `--frames DOSSIER` écrit les images PNG).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use motor3derust::app::AppState;
use motor3derust::film::{Director, Episode, audio, describe_scene};
use motor3derust::gfx::renderer::Renderer;

const USAGE: &str = "usage :
  film <episode.json> [-o sortie.mp4] [--scale F] [--shot N] [--no-audio] [--frames DOSSIER]
  film <episode.json> --still N@SECONDES sortie.png
  film <episode.json> --sheet planche.png      (3 images par plan : pour juger les cadrages d'un coup d'œil)
  film --dump <demo|scene.json> [filtre]";

#[derive(Default)]
struct Args {
    episode: Option<PathBuf>,
    out: Option<PathBuf>,
    scale: Option<f32>,
    shot: Option<usize>,
    no_audio: bool,
    frames_dir: Option<PathBuf>,
    still: Option<(usize, f32, PathBuf)>,
    sheet: Option<PathBuf>,
    dump: Option<(String, Option<String>)>,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |what: &str| it.next().ok_or(format!("{arg} : {what} attendu\n{USAGE}"));
        match arg.as_str() {
            "-o" | "--out" => a.out = Some(value("chemin")?.into()),
            "--scale" => {
                let v: f32 = value("nombre")?
                    .parse()
                    .map_err(|_| "--scale : nombre attendu")?;
                if !(0.05..=4.0).contains(&v) {
                    return Err("--scale doit être entre 0.05 et 4".into());
                }
                a.scale = Some(v);
            }
            "--shot" => {
                let n: usize = value("numéro")?
                    .parse()
                    .map_err(|_| "--shot : entier attendu")?;
                if n == 0 {
                    return Err("--shot : les plans sont numérotés à partir de 1".into());
                }
                a.shot = Some(n - 1);
            }
            "--no-audio" => a.no_audio = true,
            "--frames" => a.frames_dir = Some(value("dossier")?.into()),
            "--still" => {
                let spec = value("N@SECONDES")?;
                let (n, t) = spec.split_once('@').unwrap_or((spec.as_str(), "0"));
                let n: usize = n.parse().map_err(|_| "--still : N@SECONDES (ex. 2@1.5)")?;
                let t: f32 = t.parse().map_err(|_| "--still : N@SECONDES (ex. 2@1.5)")?;
                let path: PathBuf = it.next().ok_or("--still : chemin PNG attendu")?.into();
                if n == 0 {
                    return Err("--still : les plans sont numérotés à partir de 1".into());
                }
                a.still = Some((n - 1, t, path));
            }
            "--sheet" => a.sheet = Some(value("chemin PNG")?.into()),
            "--dump" => {
                let what = value("démo ou scène")?;
                let filter = it.next();
                a.dump = Some((what, filter));
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other if other.starts_with('-') => {
                return Err(format!("option inconnue {other}\n{USAGE}"));
            }
            other => a.episode = Some(other.into()),
        }
    }
    Ok(a)
}

/// Charge une démo ou une scène dans `app` et attend la fin des imports glTF.
fn load_for_dump(app: &mut AppState, what: &str) -> Result<(), String> {
    if Path::new(what).exists() {
        app.load_from_blocking(what)?;
    } else if !app.load_demo(what) {
        return Err(format!("« {what} » n'est ni un fichier ni une démo connue"));
    }
    while app.film_settle_imports() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}

/// Planche-contact : pour chaque plan, trois images (début, milieu, fin) réduites et mises
/// en grille — une ligne par plan. Permet de juger tous les cadrages en un seul coup d'œil.
fn contact_sheet(
    director: &Director,
    app: &mut AppState,
    renderer: &mut Renderer,
    out: &Path,
) -> Result<(), String> {
    let ep = director.episode();
    let (w, h) = (ep.width as usize, ep.height as usize);
    // Vignette ~ 480 px de large, par réduction entière.
    let k = (w / 480).max(1);
    let (tw, th) = (w / k, h / k);
    const COLS: usize = 3;
    // Numéros d'image globaux à capturer : 10 %, 50 % et 95 % de chaque plan.
    let mut wanted: Vec<(u32, usize, usize)> = Vec::new();
    let mut start = 0u32;
    for (row, shot) in ep.shots.iter().enumerate() {
        let n = ep.shot_frames(shot);
        for (col, f) in [0.10f32, 0.50, 0.95].iter().enumerate() {
            wanted.push((start + ((n - 1) as f32 * f) as u32, row, col));
        }
        start += n;
    }
    let (sw, sh) = (tw * COLS, th * ep.shots.len());
    let mut sheet = vec![0u8; sw * sh * 4];
    director.render(app, renderer, None, |n, rgba| {
        for &(_, row, col) in wanted.iter().filter(|(f, _, _)| *f == n) {
            let thumb = motor3derust::film::fx::downscale(rgba, tw, th, k);
            for y in 0..th {
                let dst = ((row * th + y) * sw + col * tw) * 4;
                sheet[dst..dst + tw * 4].copy_from_slice(&thumb[y * tw * 4..(y + 1) * tw * 4]);
            }
        }
        Ok(())
    })?;
    image::save_buffer(out, &sheet, sw as u32, sh as u32, image::ColorType::Rgba8)
        .map_err(|e| format!("écriture de {} impossible : {e}", out.display()))?;
    println!(
        "planche {} ({sw}×{sh}, {} plans × {COLS})",
        out.display(),
        ep.shots.len()
    );
    Ok(())
}

fn run() -> Result<(), String> {
    let args = parse_args()?;

    if let Some((what, filter)) = &args.dump {
        let mut app = AppState::default();
        load_for_dump(&mut app, what)?;
        print!("{}", describe_scene(&app, filter.as_deref()));
        println!("— {} objets au total", app.scene.objects.len());
        return Ok(());
    }

    let path = args.episode.clone().ok_or(USAGE)?;
    let mut ep = Episode::load(&path)?;
    if let Some(k) = args.scale {
        // Dimensions paires : exigence de yuv420p.
        ep.width = (((ep.width as f32 * k) as u32).max(16) / 2) * 2;
        ep.height = (((ep.height as f32 * k) as u32).max(16) / 2) * 2;
    }
    let (w, h, fps) = (ep.width, ep.height, ep.fps);
    let render_size = (w * ep.supersample, h * ep.supersample);
    let base_dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "episode".into());

    // Bande-son d'abord : une erreur de nom de son doit échouer avant les minutes de rendu.
    let soundtrack = if args.no_audio || args.shot.is_some() || args.still.is_some() {
        None
    } else {
        audio::mix(&ep)?
    };

    let director = Director::new(ep, &base_dir)?;
    let mut renderer = pollster::block_on(Renderer::new_headless_hq(
        render_size.0,
        render_size.1,
        director.episode().msaa,
        director.episode().shadow_size,
    ))
    .map_err(|e| format!("pas de GPU exploitable pour le rendu hors-écran : {e}"))?;
    let mut app = AppState::default();

    if let Some((idx, seconds, out)) = &args.still {
        let rgba = director.still(&mut app, &mut renderer, *idx, *seconds)?;
        image::save_buffer(out, &rgba, w, h, image::ColorType::Rgba8)
            .map_err(|e| format!("écriture de {} impossible : {e}", out.display()))?;
        println!("image {} ({w}×{h})", out.display());
        return Ok(());
    }

    if let Some(out) = &args.sheet {
        return contact_sheet(&director, &mut app, &mut renderer, out);
    }

    let total = match args.shot {
        Some(i) => director
            .episode()
            .shots
            .get(i)
            .map(|s| director.episode().shot_frames(s))
            .ok_or_else(|| format!("plan {} inexistant", i + 1))?,
        None => director.episode().total_frames(),
    };
    println!(
        "« {} » — {} plan(s), {total} images à {fps} i/s, {w}×{h} (rendu {}×{})",
        director.episode().title,
        director.episode().shots.len(),
        render_size.0,
        render_size.1
    );

    // Sortie : dossier de PNG, ou ffmpeg alimenté par un tube.
    let mut ffmpeg: Option<std::process::Child> = None;
    let mut out_path = PathBuf::new();
    if let Some(dir) = &args.frames_dir {
        std::fs::create_dir_all(dir).map_err(|e| format!("création de {} : {e}", dir.display()))?;
    } else {
        out_path = args.out.clone().unwrap_or_else(|| {
            let suffix = args
                .shot
                .map(|i| format!("-plan{}", i + 1))
                .unwrap_or_default();
            PathBuf::from("film_out").join(format!("{stem}{suffix}.mp4"))
        });
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("création de {} : {e}", parent.display()))?;
        }
        let wav_path =
            std::env::temp_dir().join(format!("rusteegear-film-{}.wav", std::process::id()));
        let log_path = ffmpeg_log_path();
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
        ])
        .args(["-s", &format!("{w}x{h}"), "-r", &fps.to_string(), "-i", "-"]);
        if let Some(track) = &soundtrack {
            audio::write_wav(&wav_path, track)
                .map_err(|e| format!("écriture de la bande-son : {e}"))?;
            cmd.arg("-i").arg(&wav_path);
        }
        cmd.args([
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-crf",
            "15",
            "-preset",
            "slow",
            "-tune",
            "animation",
        ]);
        if soundtrack.is_some() {
            cmd.args(["-c:a", "aac", "-b:a", "160k", "-shortest"]);
        }
        cmd.args(["-movflags", "+faststart"]).arg(&out_path);
        // stderr dans un fichier (pas un tube : aucun risque de blocage) pour pouvoir
        // citer la vraie raison d'un échec au lieu d'un « Broken pipe » muet.
        let log = std::fs::File::create(&log_path)
            .map_err(|e| format!("journal ffmpeg {} : {e}", log_path.display()))?;
        cmd.stderr(Stdio::from(log));
        ffmpeg = Some(cmd.stdin(Stdio::piped()).spawn().map_err(|e| {
            format!("ffmpeg introuvable ou illisible ({e}) — installez-le ou utilisez --frames")
        })?);
    }

    let started = std::time::Instant::now();
    let mut pipe = ffmpeg.as_mut().and_then(|c| c.stdin.take());
    let frames_dir = args.frames_dir.clone();
    let rendered = director.render(&mut app, &mut renderer, args.shot, |n, rgba| {
        if let Some(dir) = &frames_dir {
            let f = dir.join(format!("frame_{n:05}.png"));
            image::save_buffer(&f, rgba, w, h, image::ColorType::Rgba8)
                .map_err(|e| format!("écriture de {} : {e}", f.display()))?;
        } else if let Some(p) = pipe.as_mut() {
            p.write_all(rgba)
                .map_err(|e| format!("ffmpeg a fermé son entrée : {e}"))?;
        }
        if n % fps == 0 || n + 1 == total {
            let done = (n + 1) as f32 / total as f32;
            eprint!(
                "\r  {:>3.0} %  image {}/{total}  ({:.0} s écoulées)   ",
                done * 100.0,
                n + 1,
                started.elapsed().as_secs_f32()
            );
        }
        Ok(())
    });
    eprintln!();
    drop(pipe);
    if let Some(mut child) = ffmpeg {
        let status = child.wait().map_err(|e| format!("ffmpeg : {e}"));
        let log = std::fs::read_to_string(ffmpeg_log_path()).unwrap_or_default();
        let _ = std::fs::remove_file(ffmpeg_log_path());
        let _ = std::fs::remove_file(
            std::env::temp_dir().join(format!("rusteegear-film-{}.wav", std::process::id())),
        );
        let explain = |e: String| ffmpeg_failure(&e, &log);
        let delivered = rendered.map_err(explain)?;
        let status = status?;
        if !status.success() {
            return Err(ffmpeg_failure(&format!("ffmpeg a échoué ({status})"), &log));
        }
        let size = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
        println!(
            "✔ {delivered} images → {} ({:.1} Mo, {:.0} s de rendu)",
            out_path.display(),
            size as f64 / 1e6,
            started.elapsed().as_secs_f32()
        );
    } else {
        let delivered = rendered?;
        println!(
            "✔ {delivered} images PNG → {}",
            frames_dir.unwrap().display()
        );
    }
    Ok(())
}

/// Journal de l'erreur standard de ffmpeg (un fichier par processus).
fn ffmpeg_log_path() -> PathBuf {
    std::env::temp_dir().join(format!("rusteegear-film-{}.log", std::process::id()))
}

/// Message d'échec : l'erreur de `film` suivie des dernières lignes de ffmpeg.
fn ffmpeg_failure(err: &str, log: &str) -> String {
    let tail: Vec<&str> = log.lines().rev().take(6).collect();
    if tail.is_empty() {
        err.to_string()
    } else {
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        format!("{err}\n  ffmpeg dit :\n    {}", tail.join("\n    "))
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("film : {e}");
        std::process::exit(1);
    }
}
