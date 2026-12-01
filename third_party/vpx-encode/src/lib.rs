//! Rust interface to libvpx encoder
//!
//! This crate provides a Rust API to use
//! [libvpx](https://en.wikipedia.org/wiki/Libvpx) for encoding images.
//!
//! It it based entirely on code from [srs](https://crates.io/crates/srs).
//! Compared to the original `srs`, this code has been simplified for use as a
//! library and updated to add support for both the VP8 codec and (optionally)
//! the VP9 codec.
//!
//! # Optional features
//!
//! Compile with the cargo feature `vp9` to enable support for the VP9 codec.
//!
//! # Example
//!
//! An example of using `vpx-encode` can be found in the [`record-screen`]()
//! program. The source code for `record-screen` is in the [vpx-encode git
//! repository]().
//!
//! # Contributing
//!
//! All contributions are appreciated.

// vpx_sys is provided by the `env-libvpx-sys` crate

#![cfg_attr(
    feature = "backtrace",
    feature(error_generic_member_access, provide_any)
)]

use std::{
    mem::MaybeUninit,
    os::raw::{c_int, c_uint, c_ulong},
};

#[cfg(feature = "backtrace")]
use std::backtrace::Backtrace;
use std::{ptr, slice};

use thiserror::Error;

#[cfg(feature = "vp9")]
use vpx_sys::vp8e_enc_control_id::*;
use vpx_sys::vpx_codec_cx_pkt_kind::VPX_CODEC_CX_FRAME_PKT;
use vpx_sys::*;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum VideoCodecId {
    VP8,
    #[cfg(feature = "vp9")]
    VP9,
}

impl Default for VideoCodecId {
    #[cfg(not(feature = "vp9"))]
    fn default() -> VideoCodecId {
        VideoCodecId::VP8
    }

    #[cfg(feature = "vp9")]
    fn default() -> VideoCodecId {
        VideoCodecId::VP9
    }
}

pub struct Encoder {
    ctx: vpx_codec_ctx_t,
    /// The config the encoder was initialised with (jdv: kept for
    /// `set_bitrate`).
    cfg: vpx_codec_enc_cfg_t,
    width: usize,
    height: usize,
}

#[derive(Debug, Error)]
#[error("VPX encode error: {msg}")]
pub struct Error {
    msg: String,
    #[cfg(feature = "backtrace")]
    #[backtrace]
    backtrace: Backtrace,
}

impl From<String> for Error {
    fn from(msg: String) -> Self {
        Self {
            msg,
            #[cfg(feature = "backtrace")]
            backtrace: Backtrace::capture(),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

// jdv: `// SAFETY:` comments on every `unsafe` block, the
// `transmute` replaced by a plain cast, and the realtime controls
// (`Realtime`, `Encoder::new_realtime`, `encode_frame`, `set_bitrate`).
macro_rules! call_vpx {
    ($x:expr) => {{
        // SAFETY: every use passes one libvpx call whose pointers are valid
        // for the call: `&mut`/`&` borrows of live locals or fields, an
        // interface from `vpx_codec_vp*_cx`, or null where libvpx allows it.
        let result = unsafe { $x }; // original expression
        let result_int = result as i32;
        // if result != VPX_CODEC_OK {
        if result_int != 0 {
            return Err(Error::from(format!(
                "Function call failed (error code {}).",
                result_int
            )));
        }
        result
    }};
}

macro_rules! call_vpx_ptr {
    ($x:expr) => {{
        // SAFETY: as in `call_vpx!`: one libvpx call with valid pointer
        // arguments; a null return is checked below and never dereferenced.
        let result = unsafe { $x }; // original expression
        if result.is_null() {
            return Err(Error::from("Bad pointer.".to_string()));
        }
        result
    }};
}

impl Encoder {
    pub fn new(config: Config) -> Result<Self> {
        let i = match config.codec {
            VideoCodecId::VP8 => call_vpx_ptr!(vpx_codec_vp8_cx()),
            #[cfg(feature = "vp9")]
            VideoCodecId::VP9 => call_vpx_ptr!(vpx_codec_vp9_cx()),
        };

        if config.width % 2 != 0 {
            return Err(Error::from("Width must be divisible by 2".to_string()));
        }
        if config.height % 2 != 0 {
            return Err(Error::from("Height must be divisible by 2".to_string()));
        }

        let c = MaybeUninit::zeroed();
        // SAFETY: `vpx_codec_enc_cfg_t` is a plain C struct of integers,
        // enums whose zero value is a variant, and nullable pointers, so
        // all-zero is a valid value; libvpx fills it in next.
        let mut c = unsafe { c.assume_init() };
        call_vpx!(vpx_codec_enc_config_default(i, &mut c, 0));

        c.g_w = config.width;
        c.g_h = config.height;
        c.g_timebase.num = config.timebase[0];
        c.g_timebase.den = config.timebase[1];
        c.rc_target_bitrate = config.bitrate;

        c.g_threads = 8;
        c.g_error_resilient = VPX_ERROR_RESILIENT_DEFAULT;

        let ctx = MaybeUninit::zeroed();
        // SAFETY: `vpx_codec_ctx_t` is a C struct of nullable pointers and
        // integers; all-zero is the uninitialised state libvpx expects.
        let mut ctx = unsafe { ctx.assume_init() };

        match config.codec {
            VideoCodecId::VP8 => {
                call_vpx!(vpx_codec_enc_init_ver(
                    &mut ctx,
                    i,
                    &c,
                    0,
                    vpx_sys::VPX_ENCODER_ABI_VERSION as i32
                ));
            }
            #[cfg(feature = "vp9")]
            VideoCodecId::VP9 => {
                call_vpx!(vpx_codec_enc_init_ver(
                    &mut ctx,
                    i,
                    &c,
                    0,
                    vpx_sys::VPX_ENCODER_ABI_VERSION as i32
                ));
                // set encoder internal speed settings
                call_vpx!(vpx_codec_control_(
                    &mut ctx,
                    VP8E_SET_CPUUSED as _,
                    6 as c_int
                ));
                // set row level multi-threading
                call_vpx!(vpx_codec_control_(
                    &mut ctx,
                    VP9E_SET_ROW_MT as _,
                    1 as c_int
                ));
            }
        };

        Ok(Self {
            ctx,
            cfg: c,
            width: config.width as usize,
            height: config.height as usize,
        })
    }

    /// jdv: a VP9 encoder with the realtime controls in `rt` (VP9 only).
    #[cfg(feature = "vp9")]
    pub fn new_realtime(config: Config, rt: Realtime) -> Result<Self> {
        if config.codec != VideoCodecId::VP9 {
            return Err(Error::from("new_realtime is VP9 only".to_string()));
        }
        if !config.width.is_multiple_of(2) || !config.height.is_multiple_of(2) {
            return Err(Error::from("Width and height must be even".to_string()));
        }
        let i = call_vpx_ptr!(vpx_codec_vp9_cx());

        let c = MaybeUninit::zeroed();
        // SAFETY: as in `new`: all-zero is a valid `vpx_codec_enc_cfg_t`.
        let mut c: vpx_codec_enc_cfg_t = unsafe { c.assume_init() };
        call_vpx!(vpx_codec_enc_config_default(i, &mut c, 0));

        c.g_w = config.width;
        c.g_h = config.height;
        c.g_timebase.num = config.timebase[0];
        c.g_timebase.den = config.timebase[1];
        c.rc_target_bitrate = config.bitrate;
        c.g_threads = rt.threads;
        c.g_error_resilient = VPX_ERROR_RESILIENT_DEFAULT;
        c.g_lag_in_frames = rt.lag_in_frames;
        c.rc_end_usage = match rt.end_usage {
            EndUsage::Vbr => vpx_rc_mode::VPX_VBR,
            EndUsage::Cbr => vpx_rc_mode::VPX_CBR,
        };
        if rt.keyframes_on_request {
            c.kf_mode = vpx_kf_mode::VPX_KF_DISABLED;
        }
        c.rc_buf_sz = rt.rc_buf_ms[0];
        c.rc_buf_initial_sz = rt.rc_buf_ms[1];
        c.rc_buf_optimal_sz = rt.rc_buf_ms[2];
        c.rc_dropframe_thresh = rt.drop_frame_thresh;

        let ctx = MaybeUninit::zeroed();
        // SAFETY: as in `new`: all-zero is the uninitialised `vpx_codec_ctx_t`.
        let mut ctx = unsafe { ctx.assume_init() };
        call_vpx!(vpx_codec_enc_init_ver(
            &mut ctx,
            i,
            &c,
            0,
            vpx_sys::VPX_ENCODER_ABI_VERSION as i32
        ));
        // Initialised: from here `Drop` destroys the context on any error.
        let mut enc = Self {
            ctx,
            cfg: c,
            width: config.width as usize,
            height: config.height as usize,
        };
        enc.control(VP8E_SET_CPUUSED, rt.cpu_used)?;
        if rt.screen_content {
            // VP9E_CONTENT_SCREEN
            enc.control(VP9E_SET_TUNE_CONTENT, 1)?;
        }
        enc.control(VP9E_SET_AQ_MODE, rt.aq_mode)?;
        enc.control(VP9E_SET_TILE_COLUMNS, rt.tile_columns_log2)?;
        if rt.row_mt {
            enc.control(VP9E_SET_ROW_MT, 1)?;
        }
        Ok(enc)
    }

    #[cfg(feature = "vp9")]
    fn control(&mut self, id: vp8e_enc_control_id, value: c_int) -> Result<()> {
        call_vpx!(vpx_codec_control_(&mut self.ctx, id as _, value));
        Ok(())
    }

    /// jdv: change the target bitrate (kbit/s) in place through
    /// `vpx_codec_enc_config_set`; no re-init, so no keyframe.
    pub fn set_bitrate(&mut self, kbps: c_uint) -> Result<()> {
        let mut cfg = self.cfg;
        cfg.rc_target_bitrate = kbps;
        call_vpx!(vpx_codec_enc_config_set(&mut self.ctx, &cfg));
        self.cfg = cfg;
        Ok(())
    }

    pub fn encode(&mut self, pts: i64, data: &[u8]) -> Result<Packets<'_>> {
        self.encode_frame(pts, data, false)
    }

    /// jdv: `encode`, and with `force_keyframe` this frame is a keyframe
    /// (VPX_EFLAG_FORCE_KF).
    pub fn encode_frame(
        &mut self,
        pts: i64,
        data: &[u8],
        force_keyframe: bool,
    ) -> Result<Packets<'_>> {
        // What makes `vpx_img_wrap` below sound: `data` holds a whole I420
        // frame of `width` x `height`.
        assert!(2 * data.len() >= 3 * self.width * self.height);
        let flags = if force_keyframe {
            VPX_EFLAG_FORCE_KF as vpx_enc_frame_flags_t
        } else {
            0
        };

        let image = MaybeUninit::zeroed();
        // SAFETY: `vpx_image_t` is a C struct of integers, enums with a zero
        // variant and nullable pointers; all-zero is valid before the wrap.
        let mut image = unsafe { image.assume_init() };

        call_vpx_ptr!(vpx_img_wrap(
            &mut image,
            vpx_img_fmt::VPX_IMG_FMT_I420,
            self.width as _,
            self.height as _,
            1,
            data.as_ptr() as _,
        ));

        call_vpx!(vpx_codec_encode(
            &mut self.ctx,
            &image,
            pts,
            1, // Duration
            flags,
            vpx_sys::VPX_DL_REALTIME as c_ulong,
        ));

        Ok(Packets {
            ctx: &mut self.ctx,
            iter: ptr::null(),
        })
    }

    pub fn finish(mut self) -> Result<Finish> {
        call_vpx!(vpx_codec_encode(
            &mut self.ctx,
            ptr::null(),
            -1, // PTS
            1,  // Duration
            0,  // Flags
            vpx_sys::VPX_DL_REALTIME as c_ulong,
        ));

        Ok(Finish {
            enc: self,
            iter: ptr::null(),
        })
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: `ctx` was initialised by `vpx_codec_enc_init_ver` (an
        // `Encoder` exists only after that succeeded) and is destroyed once.
        unsafe {
            let result = vpx_codec_destroy(&mut self.ctx);
            if result != vpx_sys::VPX_CODEC_OK {
                eprintln!("failed to destroy vpx codec: {result:?}");
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    /// Compressed data.
    pub data: &'a [u8],
    /// Whether the frame is a keyframe.
    pub key: bool,
    /// Presentation timestamp (in timebase units).
    pub pts: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// The width (in pixels).
    pub width: c_uint,
    /// The height (in pixels).
    pub height: c_uint,
    /// The timebase numerator and denominator (in seconds).
    pub timebase: [c_int; 2],
    /// The target bitrate (in kilobits per second).
    pub bitrate: c_uint,
    /// The codec
    pub codec: VideoCodecId,
}

/// jdv: rate-control mode for `Realtime`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EndUsage {
    Vbr,
    Cbr,
}

/// jdv: realtime controls for `Encoder::new_realtime`. The default is
/// low-latency screen content: lag 0, CBR, cpu-used 8, AQ 3 (cyclic
/// refresh), 4 tile columns, row-mt, 8 threads, keyframes only on request,
/// a 1000/500/600 ms buffer, no frame dropping.
#[derive(Copy, Clone, Debug)]
pub struct Realtime {
    /// `g_lag_in_frames`.
    pub lag_in_frames: c_uint,
    /// `rc_end_usage`.
    pub end_usage: EndUsage,
    /// VP8E_SET_CPUUSED.
    pub cpu_used: c_int,
    /// VP9E_SET_TUNE_CONTENT 1 (screen).
    pub screen_content: bool,
    /// VP9E_SET_AQ_MODE.
    pub aq_mode: c_int,
    /// VP9E_SET_TILE_COLUMNS (log2 of the tile column count).
    pub tile_columns_log2: c_int,
    /// VP9E_SET_ROW_MT 1.
    pub row_mt: bool,
    /// `g_threads`.
    pub threads: c_uint,
    /// `kf_mode` VPX_KF_DISABLED: keyframes only on `force_keyframe`.
    pub keyframes_on_request: bool,
    /// `rc_buf_sz`, `rc_buf_initial_sz`, `rc_buf_optimal_sz` (ms).
    pub rc_buf_ms: [c_uint; 3],
    /// `rc_dropframe_thresh`.
    pub drop_frame_thresh: c_uint,
}

impl Default for Realtime {
    fn default() -> Self {
        Self {
            lag_in_frames: 0,
            end_usage: EndUsage::Cbr,
            cpu_used: 8,
            screen_content: true,
            aq_mode: 3,
            tile_columns_log2: 2,
            row_mt: true,
            threads: 8,
            keyframes_on_request: true,
            rc_buf_ms: [1000, 500, 600],
            drop_frame_thresh: 0,
        }
    }
}

pub struct Packets<'a> {
    ctx: &'a mut vpx_codec_ctx_t,
    iter: vpx_codec_iter_t,
}

impl<'a> Iterator for Packets<'a> {
    type Item = Frame<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            // SAFETY: `ctx` is an initialised encoder borrowed mutably for
            // 'a, so no encode call can free the packet buffers meanwhile; a
            // non-null packet is valid until the next encode, and a frame
            // packet's `buf` holds `sz` bytes.
            unsafe {
                let pkt = vpx_codec_get_cx_data(self.ctx, &mut self.iter);
                if pkt.is_null() {
                    return None;
                } else if (*pkt).kind == VPX_CODEC_CX_FRAME_PKT {
                    let f = &(*pkt).data.frame;
                    return Some(Frame {
                        data: slice::from_raw_parts(f.buf as _, f.sz as usize),
                        key: (f.flags & VPX_FRAME_IS_KEY) != 0,
                        pts: f.pts,
                    });
                } else {
                    // Ignore the packet.
                }
            }
        }
    }
}

pub struct Finish {
    enc: Encoder,
    iter: vpx_codec_iter_t,
}

impl Finish {
    pub fn next(&mut self) -> Result<Option<Frame<'_>>> {
        let mut tmp = Packets {
            ctx: &mut self.enc.ctx,
            iter: self.iter,
        };

        if let Some(packet) = tmp.next() {
            self.iter = tmp.iter;
            Ok(Some(packet))
        } else {
            call_vpx!(vpx_codec_encode(
                tmp.ctx,
                ptr::null(),
                -1, // PTS
                1,  // Duration
                0,  // Flags
                vpx_sys::VPX_DL_REALTIME as c_ulong,
            ));

            tmp.iter = ptr::null();
            if let Some(packet) = tmp.next() {
                self.iter = tmp.iter;
                Ok(Some(packet))
            } else {
                Ok(None)
            }
        }
    }
}
