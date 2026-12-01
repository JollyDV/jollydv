//! The Opus encoder for the audio path: 48000 Hz, stereo, one 20 ms frame
//! per packet, 96000 bit/s VBR, application `Audio`, the library's default complexity.

/// Samples per channel in one 20 ms frame at 48 kHz.
const FRAME: usize = 960;
/// The largest Opus packet (RFC 6716 §3.2.1).
const MAX_PACKET: usize = 1275;
/// The bitrate.
const BITRATE: i32 = 96_000;

/// One Opus encoder in the fixed form above.
pub struct OpusEncoder {
    enc: opus::Encoder,
}

impl OpusEncoder {
    /// Makes the encoder: 48000 Hz, 2 channels, `Audio`, 96000 bit/s, VBR on; complexity is left alone.
    pub fn new() -> Result<Self, String> {
        let mut enc = opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::Audio)
            .map_err(|e| format!("opus encoder: {e}"))?;
        enc.set_bitrate(opus::Bitrate::Bits(BITRATE))
            .map_err(|e| format!("opus bitrate: {e}"))?;
        enc.set_vbr(true).map_err(|e| format!("opus vbr: {e}"))?;
        Ok(Self { enc })
    }

    /// Encodes one 20 ms frame of interleaved stereo into one packet of 1 to 1275 bytes.
    pub fn encode(&mut self, pcm: &[f32; FRAME * 2]) -> Result<Vec<u8>, String> {
        let pkt = self
            .enc
            .encode_vec_float(pcm, MAX_PACKET)
            .map_err(|e| format!("opus encode: {e}"))?;
        if pkt.is_empty() || pkt.len() > MAX_PACKET {
            return Err(format!("opus packet of {} bytes", pkt.len()));
        }
        Ok(pkt)
    }

    /// Resets the encoder's state, so the next packet decodes with a fresh decoder (the audio body's `first` flag).
    pub fn reset(&mut self) {
        // OPUS_RESET_STATE on a valid encoder cannot fail; nothing to report if it did.
        let _ = self.enc.reset_state();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAMES: usize = 50;

    fn tone(frame: usize) -> [f32; FRAME * 2] {
        let mut pcm = [0f32; FRAME * 2];
        for i in 0..FRAME {
            let n = (frame * FRAME + i) as f32;
            let s = 0.25 * (2.0 * std::f32::consts::PI * 440.0 * n / 48_000.0).sin();
            pcm[2 * i] = s;
            pcm[2 * i + 1] = s;
        }
        pcm
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / x.len() as f64).sqrt()
    }

    fn decoder() -> opus::Decoder {
        opus::Decoder::new(48_000, opus::Channels::Stereo).expect("decoder")
    }

    fn decode(dec: &mut opus::Decoder, pkt: &[u8]) -> Vec<f32> {
        let mut out = vec![0f32; FRAME * 2 * 6];
        let n = dec.decode_float(pkt, &mut out, false).expect("decode");
        assert_eq!(n, FRAME, "960 samples per channel");
        out.truncate(n * 2);
        out
    }

    #[test]
    fn tone_round_trips_within_limits() {
        let mut enc = OpusEncoder::new().expect("encoder");
        let mut dec = decoder();
        let (mut input, mut output, mut total) = (Vec::new(), Vec::new(), 0usize);
        for f in 0..FRAMES {
            let pcm = tone(f);
            let pkt = enc.encode(&pcm).expect("encode");
            assert!(
                (1..=MAX_PACKET).contains(&pkt.len()),
                "packet of {} bytes",
                pkt.len()
            );
            total += pkt.len();
            let out = decode(&mut dec, &pkt);
            if f >= 5 {
                input.extend_from_slice(&pcm);
                output.extend_from_slice(&out);
            }
        }
        let db = 20.0 * (rms(&output) / rms(&input)).log10();
        assert!(db.abs() < 3.0, "RMS off by {db} dB");
        assert!(
            total / FRAMES < 480,
            "average packet of {} bytes",
            total / FRAMES
        );
    }

    #[test]
    fn silence_is_small() {
        let mut enc = OpusEncoder::new().expect("encoder");
        let pcm = [0f32; FRAME * 2];
        for f in 0..FRAMES {
            let pkt = enc.encode(&pcm).expect("encode");
            assert!(!pkt.is_empty() && pkt.len() <= MAX_PACKET);
            if f > 0 {
                assert!(pkt.len() < 16, "silent frame {f} gave {} bytes", pkt.len());
            }
        }
    }

    #[test]
    fn packet_after_reset_decodes_fresh() {
        let mut enc = OpusEncoder::new().expect("encoder");
        for f in 0..10 {
            enc.encode(&tone(f)).expect("encode");
        }
        enc.reset();
        let pkt = enc.encode(&tone(10)).expect("encode");
        let out = decode(&mut decoder(), &pkt);
        assert_eq!(out.len(), FRAME * 2);
    }
}
