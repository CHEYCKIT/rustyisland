//! Pure math for the Music progress-bar styles: adaptive audio-beat onset detector (for Comet),
//! deterministic per-song bar heights (for Song shape), and elongated wave curves (for Wave & Hearts).

use std::f32::consts::TAU;

/// Adaptive onset/beat detector fed by Windows Core Audio render endpoint peak readings (`0.0..=1.0`).
/// Normalizes against a rolling baseline so beats register cleanly across quiet and loud playback levels.
#[derive(Clone, Debug)]
pub struct BeatDetector {
    fast_env: f32,
    slow_env: f32,
    cooldown: f32,
    pulse: f32,
}

impl Default for BeatDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl BeatDetector {
    pub fn new() -> Self {
        Self {
            fast_env: 0.0,
            slow_env: 0.0,
            cooldown: 0.0,
            pulse: 0.0,
        }
    }

    /// Advances the detector by `dt` seconds with the latest peak level (`0.0..=1.0`) and returns
    /// the visual beat pulse in `0.0..=1.0`.
    pub fn update(&mut self, peak: f32, dt: f32) -> f32 {
        let dt = dt.clamp(0.0, 0.1);
        let peak = if peak.is_finite() { peak.clamp(0.0, 1.0) } else { 0.0 };
        self.cooldown = (self.cooldown - dt).max(0.0);

        if peak < 0.008 {
            let decay = (-dt * 8.0).exp();
            self.fast_env *= decay;
            self.slow_env *= (-dt * 3.0).exp();
            self.pulse *= decay;
            if self.pulse < 0.002 {
                self.pulse = 0.0;
            }
            return self.pulse;
        }

        // Seed envelopes on first non-silent sample so startup does not false-trigger a giant beat.
        if self.slow_env < 0.005 {
            self.fast_env = peak;
            self.slow_env = peak;
            return self.pulse;
        }

        let baseline = self.slow_env.max(0.02);
        let onset = ((peak - self.slow_env).max(peak - self.fast_env * 1.05)) / baseline;

        let a_fast = 1.0 - (-dt / 0.045).exp();
        let a_slow = 1.0 - (-dt / if peak < self.slow_env { 0.28 } else { 0.42 }).exp();
        self.fast_env += (peak - self.fast_env) * a_fast;
        self.slow_env += (peak - self.slow_env) * a_slow;

        if self.cooldown <= 0.0 && onset > 0.16 && peak > 0.015 {
            let hit = ((onset - 0.10) * 1.45).clamp(0.42, 1.0);
            self.pulse = self.pulse.max(hit);
            self.cooldown = 0.14;
        } else {
            self.pulse *= (-dt * 6.5).exp();
            if self.pulse < 0.002 {
                self.pulse = 0.0;
            }
        }
        self.pulse
    }
}

/// Deterministic musical-looking bar heights (`0.22..=1.0`) for `ProgressStyle::SongShape`,
/// seeded from track metadata so each song gets a stable signature silhouette.
pub fn song_bars(title: &str, artist: &str, duration: f64, count: usize) -> Vec<f32> {
    if count == 0 {
        return Vec::new();
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in title.bytes().chain([1u8]).chain(artist.bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let dur_bits = (duration.max(0.0).round() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut state = h ^ dur_bits ^ 0x517c_c1b7_2722_0a95;
    if state == 0 {
        state = 0xdead_beef_cafe_babe;
    }

    let mut raw = Vec::with_capacity(count);
    for i in 0..count {
        // SplitMix64 step
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        let u = ((z >> 40) as f32) / ((1u32 << 24) as f32);

        // Gentle intro/outro phrase envelope + musical undulation
        let t = i as f32 / (count.saturating_sub(1).max(1) as f32);
        let env = 0.55 + 0.45 * (t * std::f32::consts::PI).sin().max(0.0).powf(0.55);
        let phrase = 0.72 + 0.28 * (t * TAU * 2.5 + (h & 0xff) as f32 * 0.05).sin().abs();
        raw.push((0.20 + u * 0.80) * env * phrase);
    }

    // Light 3-tap smoothing so adjacent bars form organic phrases rather than harsh static.
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let prev = raw[i.saturating_sub(1)];
        let cur = raw[i];
        let next = raw[(i + 1).min(count - 1)];
        out.push((prev * 0.22 + cur * 0.56 + next * 0.22).clamp(0.22, 1.0));
    }
    out
}

/// Vertical displacement (`-1.0..=1.0`) along the elongated wave used by `ProgressStyle::Hearts`.
/// Stays curved even when paused (never flat); drifts gently along the wave while playing.
pub fn hearts_wave(t: f32, phase: f32) -> f32 {
    (t * TAU * 1.5 - phase).sin()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beat_detector_pulses_on_audio_transients_and_decays_in_silence() {
        let mut bd = BeatDetector::new();
        // Prime steady quiet bed
        for _ in 0..10 {
            bd.update(0.15, 0.016);
        }
        // Kick transient
        let hit = bd.update(0.45, 0.016);
        assert!(hit >= 0.42, "expected beat pulse, got {hit}");
        // Silence decays cleanly to zero
        let mut v = hit;
        for _ in 0..90 {
            v = bd.update(0.0, 0.016);
        }
        assert_eq!(v, 0.0);
    }

    #[test]
    fn song_bars_are_deterministic_bounded_and_track_specific() {
        let a1 = song_bars("Track A", "Artist", 210.0, 40);
        let a2 = song_bars("Track A", "Artist", 210.0, 40);
        let b = song_bars("Track B", "Artist", 210.0, 40);
        assert_eq!(a1, a2);
        assert_ne!(a1, b);
        assert_eq!(a1.len(), 40);
        assert!(a1.iter().all(|&v| (0.22..=1.0).contains(&v)));
    }

    #[test]
    fn hearts_wave_is_elongated_not_flat() {
        let samples: Vec<f32> = (0..16).map(|i| hearts_wave(i as f32 / 15.0, 0.0)).collect();
        let min = samples.iter().copied().fold(f32::INFINITY, f32::min);
        let max = samples.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(max - min > 1.8, "hearts wave should span nearly full [-1, 1] wave: {min}..{max}");
    }
}
