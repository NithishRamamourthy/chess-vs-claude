//! Move sounds. The sounds are made in code (no audio files) and played with the Windows
//! `PlaySound` API, so no extra libraries are needed. On other systems this does nothing.

use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Move,
    Capture,
    Check,
    GameEnd,
    Notify,
}

const RATE: u32 = 22_050;

/// A mono 16-bit WAV file in memory.
pub fn wav(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

/// A short percussive "knock": a few decaying partials plus a little noise.
fn knock(freq: f32, ms: u32, gain: f32) -> Vec<f32> {
    let n = (RATE * ms / 1000) as usize;
    let mut seed: u32 = 0x1234_5678;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let env = (-t * 55.0).exp();
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed as f32 / u32::MAX as f32 - 0.5) * (-t * 300.0).exp();
            let tone =
                (std::f32::consts::TAU * freq * t).sin() * 0.6 + (std::f32::consts::TAU * freq * 2.7 * t).sin() * 0.25;
            (tone * env + noise * 0.8) * gain
        })
        .collect()
}

fn tones(notes: &[(f32, u32)], gain: f32) -> Vec<f32> {
    let mut out = Vec::new();
    for &(freq, ms) in notes {
        let n = (RATE * ms / 1000) as usize;
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            let attack = (t * 200.0).min(1.0);
            let env = attack * (-t * 6.0).exp();
            out.push((std::f32::consts::TAU * freq * t).sin() * env * gain);
        }
    }
    out
}

pub fn samples(s: Sound) -> Vec<f32> {
    match s {
        Sound::Move => knock(420.0, 90, 0.7),
        Sound::Capture => {
            let mut a = knock(300.0, 60, 0.8);
            a.extend(knock(260.0, 110, 0.9));
            a
        }
        Sound::Check => tones(&[(880.0, 90), (1175.0, 140)], 0.35),
        Sound::GameEnd => tones(&[(523.0, 150), (659.0, 150), (784.0, 320)], 0.35),
        Sound::Notify => tones(&[(988.0, 120)], 0.25),
    }
}

fn bank() -> &'static [(Sound, Vec<u8>)] {
    static BANK: OnceLock<Vec<(Sound, Vec<u8>)>> = OnceLock::new();
    BANK.get_or_init(|| {
        [Sound::Move, Sound::Capture, Sound::Check, Sound::GameEnd, Sound::Notify]
            .into_iter()
            .map(|s| (s, wav(&samples(s))))
            .collect()
    })
}

#[cfg(windows)]
pub fn play(s: Sound) {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(psz: *const u16, hmod: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_MEMORY: u32 = 0x0004;
    if let Some((_, data)) = bank().iter().find(|(k, _)| *k == s) {
        // The buffer lives for the whole program (static), as SND_ASYNC requires.
        unsafe {
            PlaySoundW(
                data.as_ptr() as *const u16,
                std::ptr::null_mut(),
                SND_ASYNC | SND_NODEFAULT | SND_MEMORY,
            );
        }
    }
}

#[cfg(not(windows))]
pub fn play(s: Sound) {
    let _ = bank().iter().find(|(k, _)| *k == s);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_files_are_well_formed() {
        for (s, data) in bank() {
            assert_eq!(&data[0..4], b"RIFF", "{s:?}");
            assert_eq!(&data[8..16], b"WAVEfmt ");
            let riff_len = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
            assert_eq!(riff_len + 8, data.len());
            let data_len = u32::from_le_bytes(data[40..44].try_into().unwrap()) as usize;
            assert_eq!(data_len + 44, data.len());
            assert!(data.len() > 1000);
        }
        let v = samples(Sound::Capture);
        assert!(v.iter().all(|x| x.abs() <= 1.0));
    }
}
