//! OpenH264 (libloading) and libvpx; lossless tiles; classifier
#![forbid(unsafe_code)]

pub mod h264;
pub mod lossless;
/// The audio path's Opus encoder: Linux only, as its dependency.
#[cfg(target_os = "linux")]
pub mod opus;
pub mod tiles;
/// Not on Windows, which builds H.264 only.
#[cfg(not(windows))]
pub mod vp9;

#[cfg(all(test, target_os = "linux"))]
mod opus_smoke {
    /// The opus crate builds and links; no audio is encoded.
    #[test]
    fn opus_encoder_constructs() {
        opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::Audio)
            .expect("opus encoder");
    }
}
