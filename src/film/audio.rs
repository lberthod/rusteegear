//! Bande-son hors-ligne : les bruitages et notes de tube du moteur sont synthétisés en
//! mémoire (`runtime::sfx`) ; on les mixe ici à leur instant dans une piste mono 44,1 kHz
//! que `ffmpeg` joint à la vidéo. Aucun périphérique audio n'est ouvert.

use std::collections::HashMap;

use super::model::Episode;

pub const SAMPLE_RATE: u32 = 44_100;

/// Échantillons 16 bits d'un WAV PCM mono produit par `runtime::sfx` (en-tête de 44 octets).
pub fn wav_samples(wav: &[u8]) -> Vec<i16> {
    wav.get(44..)
        .unwrap_or(&[])
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect()
}

/// Mixe tous les sons de l'épisode. `None` si l'épisode est muet.
pub fn mix(ep: &Episode) -> Result<Option<Vec<i16>>, String> {
    let total = (ep.total_frames() as f64 / ep.fps as f64 * SAMPLE_RATE as f64).round() as usize;
    let mut acc = vec![0i32; total];
    let mut cache: HashMap<String, Vec<i16>> = HashMap::new();
    let mut any = false;
    let mut shot_start = 0.0f64;
    for (i, shot) in ep.shots.iter().enumerate() {
        for sound in &shot.sounds {
            let (key, samples) = match (&sound.sfx, &sound.tube) {
                (Some(name), None) => {
                    let key = format!("sfx:{name}");
                    if !cache.contains_key(&key) {
                        let wav = crate::runtime::sfx::sfx_wav_by_name(name).ok_or_else(|| {
                            format!(
                                "plan {} : son inconnu « {name} » (jump, pickup, win, lose, hit, \
                                 defeat, wave, ally, wake)",
                                i + 1
                            )
                        })?;
                        cache.insert(key.clone(), wav_samples(&wav));
                    }
                    (key.clone(), &cache[&key])
                }
                (None, Some(note)) => {
                    let key = format!("tube:{note}");
                    if !cache.contains_key(&key) {
                        let hz = crate::runtime::sfx::note_hz(note).ok_or_else(|| {
                            format!("plan {} : note inconnue « {note} » (ex. A4, C#3)", i + 1)
                        })?;
                        cache.insert(
                            key.clone(),
                            wav_samples(&crate::runtime::sfx::tube_wav_for(hz)),
                        );
                    }
                    (key.clone(), &cache[&key])
                }
                _ => unreachable!("validé par Episode::validate"),
            };
            let start = ((shot_start + sound.at as f64) * SAMPLE_RATE as f64).round() as usize;
            let gain = sound.force.clamp(0.0, 1.0);
            for (k, s) in samples.iter().enumerate() {
                if let Some(a) = acc.get_mut(start + k) {
                    *a += (*s as f32 * gain) as i32;
                    any = true;
                }
            }
            let _ = key;
        }
        shot_start += ep.shot_frames(shot) as f64 / ep.fps as f64;
    }
    if !any {
        return Ok(None);
    }
    Ok(Some(
        acc.into_iter()
            .map(|v| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16)
            .collect(),
    ))
}

/// Écrit une piste mono 16 bits en WAV.
pub fn write_wav(path: &std::path::Path, samples: &[i16]) -> std::io::Result<()> {
    let data_len = (samples.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    v.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_episode_has_no_soundtrack() {
        let ep = Episode::from_json(r#"{"shots":[{"duration":1}]}"#).unwrap();
        assert!(mix(&ep).unwrap().is_none());
    }

    #[test]
    fn sounds_land_at_their_absolute_time_and_the_track_matches_the_video_length() {
        let ep = Episode::from_json(
            r#"{"fps":30,"shots":[
                {"duration":1},
                {"duration":1,"sounds":[{"at":0.5,"sfx":"hit"},{"at":0.0,"tube":"A4","force":0.5}]}
            ]}"#,
        )
        .unwrap();
        let track = mix(&ep).unwrap().expect("bande-son");
        assert_eq!(track.len(), 2 * SAMPLE_RATE as usize);
        let sr = SAMPLE_RATE as usize;
        assert!(
            track[..sr].iter().all(|&s| s == 0),
            "rien pendant le plan 1"
        );
        assert!(
            track[sr..sr + 100].iter().any(|&s| s != 0),
            "le tube sonne à 1,0 s"
        );
        let hit = sr + sr / 2;
        assert!(
            track[hit..hit + 800].iter().any(|&s| s.abs() > 1000),
            "le coup à 1,5 s"
        );
    }

    #[test]
    fn unknown_sounds_are_reported() {
        let ep =
            Episode::from_json(r#"{"shots":[{"duration":1,"sounds":[{"sfx":"boum"}]}]}"#).unwrap();
        assert!(mix(&ep).unwrap_err().contains("boum"));
        let ep =
            Episode::from_json(r#"{"shots":[{"duration":1,"sounds":[{"tube":"Z9"}]}]}"#).unwrap();
        assert!(mix(&ep).unwrap_err().contains("Z9"));
    }

    #[test]
    fn wav_roundtrip() {
        let dir = std::env::temp_dir().join("rusteegear_film_wav_test.wav");
        write_wav(&dir, &[1, -2, 3]).unwrap();
        let bytes = std::fs::read(&dir).unwrap();
        assert_eq!(wav_samples(&bytes), vec![1, -2, 3]);
        let _ = std::fs::remove_file(dir);
    }
}
