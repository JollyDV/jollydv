//! X11 screen capture: MIT-SHM image grabs of the root window plus XDamage regions.

use std::error::Error;
use std::os::fd::{AsRawFd, RawFd};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::damage::{self, ConnectionExt as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
use x11rb::rust_connection::RustConnection;

pub use crate::{Frame, Rect};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// The slice of the X connection that damage tracking needs; a seam so tests can fake it.
trait DamageConn {
    fn new_id(&self) -> Result<u32>;
    /// Create a damage object on `root` and wait until the server has processed it.
    fn create(&self, id: damage::Damage, root: u32) -> Result<()>;
    fn destroy(&self, id: damage::Damage) -> Result<()>;
    fn subtract(&self, id: damage::Damage) -> Result<()>;
    /// Drain queued events, returning the rectangles reported for damage object `id`.
    fn poll_rects(&self, id: damage::Damage) -> Result<Vec<Rect>>;
}

impl DamageConn for RustConnection {
    fn new_id(&self) -> Result<u32> {
        Ok(self.generate_id()?)
    }
    fn create(&self, id: damage::Damage, root: u32) -> Result<()> {
        self.damage_create(id, root, damage::ReportLevel::RAW_RECTANGLES)?;
        // The server reports the whole window as damaged when the object is created. A round trip
        // queues that event now, so the next poll drains it instead of a later capture seeing it.
        self.get_input_focus()?.reply()?;
        Ok(())
    }
    fn destroy(&self, id: damage::Damage) -> Result<()> {
        self.damage_destroy(id)?;
        self.flush()?;
        Ok(())
    }
    fn subtract(&self, id: damage::Damage) -> Result<()> {
        self.damage_subtract(id, x11rb::NONE, x11rb::NONE)?;
        Ok(())
    }
    fn poll_rects(&self, id: damage::Damage) -> Result<Vec<Rect>> {
        let mut out = Vec::new();
        while let Some(ev) = self.poll_for_event()? {
            if let Event::DamageNotify(d) = ev
                && d.damage == id
            {
                out.push(Rect {
                    x: d.area.x.max(0) as u16,
                    y: d.area.y.max(0) as u16,
                    w: d.area.width,
                    h: d.area.height,
                });
            }
        }
        Ok(out)
    }
}

/// Owns the XDamage object; while paused there is none, so no events queue.
struct DamageTracker {
    id: Option<damage::Damage>,
    root: u32,
    full: Rect,
    force_full: bool,
    /// Rectangles read by `wait_damage` and not yet handed out by `take`.
    kept: Vec<Rect>,
}

impl DamageTracker {
    fn start(conn: &impl DamageConn, root: u32, full: Rect) -> Result<Self> {
        let mut t = Self {
            id: None,
            root,
            full,
            force_full: true,
            kept: Vec::new(),
        };
        t.resume(conn)?;
        Ok(t)
    }

    /// Destroy the damage object. Idempotent.
    fn pause(&mut self, conn: &impl DamageConn) -> Result<()> {
        if let Some(id) = self.id.take() {
            conn.destroy(id)?;
        }
        self.kept.clear();
        Ok(())
    }

    /// Read what is queued; true if a DamageNotify for our object is waiting for the next `take`.
    fn drain(&mut self, conn: &impl DamageConn) -> Result<bool> {
        let Some(id) = self.id else {
            return Ok(false);
        };
        let rects = conn.poll_rects(id)?;
        self.kept.extend(rects);
        Ok(!self.kept.is_empty())
    }

    /// Recreate the damage object (if paused) and mark the whole screen damaged.
    fn resume(&mut self, conn: &impl DamageConn) -> Result<()> {
        if self.id.is_none() {
            let id = conn.new_id()?;
            conn.create(id, self.root)?;
            self.id = Some(id);
        }
        self.force_full = true;
        Ok(())
    }

    /// Damage since the last call: the whole screen once after start or resume, and while
    /// paused, when no events are read.
    fn take(&mut self, conn: &impl DamageConn) -> Result<Vec<Rect>> {
        let Some(id) = self.id else {
            return Ok(vec![self.full]);
        };
        let mut rects = std::mem::take(&mut self.kept);
        rects.extend(conn.poll_rects(id)?);
        // Reset the server-side region before grabbing so later changes raise new events.
        conn.subtract(id)?;
        if std::mem::take(&mut self.force_full) {
            return Ok(vec![self.full]);
        }
        Ok(rects)
    }
}

/// Like `x11rb::connect`, but also returns the socket's fd (owned by the connection) for poll(2).
fn connect_with_fd(display: Option<&str>) -> Result<(RustConnection, usize, RawFd)> {
    use x11rb::reexports::x11rb_protocol::parse_display::parse_display;
    use x11rb::reexports::x11rb_protocol::xauth::get_auth;
    use x11rb::rust_connection::DefaultStream;
    let parsed = parse_display(display)?;
    let mut last: Option<Box<dyn Error + Send + Sync>> = None;
    for addr in parsed.connect_instruction() {
        match DefaultStream::connect(&addr) {
            Ok((stream, (family, address))) => {
                let fd = stream.as_raw_fd();
                let screen = usize::from(parsed.screen);
                // The cookie, looked up as `x11rb::connect` does: a session's Xorg runs with `-auth`, and
                // `connect_to_stream` alone sent no authorization (a real Xorg answered "Authorization required").
                let (name, data) = get_auth(family, &address, parsed.display)
                    .unwrap_or(None)
                    .unwrap_or_default();
                let conn =
                    RustConnection::connect_to_stream_with_auth_info(stream, screen, name, data)?;
                return Ok((conn, screen, fd));
            }
            Err(e) => last = Some(e.into()),
        }
    }
    Err(last.unwrap_or_else(|| "no usable display address".into()))
}

pub struct X11Capture {
    conn: RustConnection,
    fd: RawFd,
    root: u32,
    width: u16,
    height: u16,
    damage: DamageTracker,
    seg: shm::Seg,
    ptr: *mut u8,
    len: usize,
}

// SAFETY: `ptr` is a private SysV shm mapping owned exclusively by this struct.
unsafe impl Send for X11Capture {}

impl X11Capture {
    /// Connect to `display` (None = $DISPLAY) and set up SHM and damage tracking on the root window.
    pub fn connect(display: Option<&str>) -> Result<Self> {
        let (conn, screen_num, fd) = connect_with_fd(display)?;
        let screen = &conn.setup().roots[screen_num];
        let (root, width, height, depth) = (
            screen.root,
            screen.width_in_pixels,
            screen.height_in_pixels,
            screen.root_depth,
        );
        let bpp = conn
            .setup()
            .pixmap_formats
            .iter()
            .find(|f| f.depth == depth)
            .map(|f| f.bits_per_pixel);
        if bpp != Some(32)
            || conn.setup().image_byte_order != x11rb::protocol::xproto::ImageOrder::LSB_FIRST
        {
            return Err("unsupported root pixel format (need 32bpp little-endian)".into());
        }
        conn.shm_query_version()?.reply()?;
        conn.xfixes_query_version(5, 0)?.reply()?;
        conn.damage_query_version(1, 1)?.reply()?;

        let len = usize::from(width) * usize::from(height) * 4;
        // SAFETY: plain libc calls; results are checked before use.
        let (shmid, ptr) = unsafe {
            let id = libc::shmget(libc::IPC_PRIVATE, len, libc::IPC_CREAT | 0o600);
            if id < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let p = libc::shmat(id, std::ptr::null(), 0);
            if p as isize == -1 {
                let e = std::io::Error::last_os_error();
                libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut());
                return Err(e.into());
            }
            (id, p.cast::<u8>())
        };
        let seg = conn.generate_id()?;
        let attached: Result<()> = (|| {
            conn.shm_attach(seg, shmid as u32, false)?.check()?;
            Ok(())
        })();
        // SAFETY: marks the segment for removal once all attachments (ours and the server's) go away.
        unsafe { libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut()) };
        if let Err(e) = attached {
            // SAFETY: `ptr` came from a successful shmat above.
            unsafe { libc::shmdt(ptr.cast()) };
            return Err(e);
        }

        let full = Rect {
            x: 0,
            y: 0,
            w: width,
            h: height,
        };
        let damage = DamageTracker::start(&conn, root, full)?;
        Ok(Self {
            conn,
            fd,
            root,
            width,
            height,
            damage,
            seg,
            ptr,
            len,
        })
    }

    /// Stop damage tracking (destroy the XDamage object) so no events queue while the agent is
    /// paused. Idempotent.
    pub fn pause(&mut self) -> Result<()> {
        self.damage.pause(&self.conn)
    }

    /// Restart damage tracking; the next capture reports the whole screen as damaged.
    pub fn resume(&mut self) -> Result<()> {
        self.damage.resume(&self.conn)
    }

    /// Block until a DamageNotify for our damage object is queued (true) or `timeout` passes
    /// (false). Returns false at once while paused; a zero timeout never blocks. Events read here
    /// are kept for the next `capture`.
    pub fn wait_damage(&mut self, timeout: Duration) -> Result<bool> {
        // Drain first: a reply wait (e.g. in `capture`) can queue events that poll(2) never reports.
        if self.damage.drain(&self.conn)? {
            return Ok(true);
        }
        if self.damage.id.is_none() || timeout.is_zero() {
            return Ok(false);
        }
        let deadline = Instant::now() + timeout;
        let mut pfd = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            // Round up so a sub-millisecond remainder doesn't spin.
            let ms = left.as_micros().div_ceil(1000).min(i32::MAX as u128) as libc::c_int;
            // SAFETY: `pfd` is a valid pollfd and we pass a count of 1.
            let n = unsafe { libc::poll(&mut pfd, 1, ms) };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e.into());
            }
            if n > 0 && self.damage.drain(&self.conn)? {
                return Ok(true);
            }
        }
    }

    /// Grab the screen now. Does not block waiting for changes; `damage` lists what changed since
    /// the previous call (clipped to the screen, possibly overlapping).
    pub fn capture(&mut self) -> Result<Frame> {
        let damage = self.damage.take(&self.conn)?;
        self.conn
            .shm_get_image(
                self.root,
                0,
                0,
                self.width,
                self.height,
                !0,
                ImageFormat::Z_PIXMAP.into(),
                self.seg,
                0,
            )?
            .reply()?;
        let mut bgra = vec![0u8; self.len];
        // SAFETY: `ptr` maps `len` bytes for the life of `self`; the server finished writing when
        // the reply arrived and `bgra` is a separate allocation of the same length.
        unsafe { std::ptr::copy_nonoverlapping(self.ptr, bgra.as_mut_ptr(), self.len) };
        bgra.as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p[3] = 255);
        Ok(Frame {
            width: self.width,
            height: self.height,
            bgra,
            damage,
        })
    }
}

impl Drop for X11Capture {
    fn drop(&mut self) {
        let _ = self.conn.shm_detach(self.seg);
        let _ = self.damage.pause(&self.conn);
        let _ = self.conn.flush();
        // SAFETY: `ptr` came from a successful shmat and is not used after this.
        unsafe { libc::shmdt(self.ptr.cast()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use x11rb::protocol::xproto::{CreateGCAux, Rectangle};

    use std::cell::{Cell, RefCell};

    /// Fake connection: tracks live damage objects and counts the damage events read.
    #[derive(Default)]
    struct Fake {
        next: Cell<u32>,
        live: RefCell<Vec<u32>>,
        queued: RefCell<Vec<Rect>>,
        read: Cell<usize>,
    }
    impl DamageConn for Fake {
        fn new_id(&self) -> Result<u32> {
            self.next.set(self.next.get() + 1);
            Ok(self.next.get())
        }
        fn create(&self, id: u32, _root: u32) -> Result<()> {
            self.live.borrow_mut().push(id);
            Ok(())
        }
        fn destroy(&self, id: u32) -> Result<()> {
            self.live.borrow_mut().retain(|i| *i != id);
            Ok(())
        }
        fn subtract(&self, _id: u32) -> Result<()> {
            Ok(())
        }
        fn poll_rects(&self, _id: u32) -> Result<Vec<Rect>> {
            let out = std::mem::take(&mut *self.queued.borrow_mut());
            self.read.set(self.read.get() + out.len());
            Ok(out)
        }
    }

    const FULL: Rect = Rect {
        x: 0,
        y: 0,
        w: 320,
        h: 200,
    };
    const SMALL: Rect = Rect {
        x: 1,
        y: 2,
        w: 3,
        h: 4,
    };

    #[test]
    fn pause_then_resume_yields_one_full_region() {
        let c = Fake::default();
        let mut t = DamageTracker::start(&c, 1, FULL).unwrap();
        assert_eq!(t.take(&c).unwrap(), vec![FULL]);
        c.queued.borrow_mut().push(SMALL);
        assert_eq!(t.take(&c).unwrap(), vec![SMALL]);
        t.pause(&c).unwrap();
        t.pause(&c).unwrap();
        assert!(c.live.borrow().is_empty());
        t.resume(&c).unwrap();
        assert_eq!(c.live.borrow().len(), 1);
        c.queued.borrow_mut().push(SMALL);
        assert_eq!(t.take(&c).unwrap(), vec![FULL]);
        assert!(t.take(&c).unwrap().is_empty());
    }

    #[test]
    fn no_damage_events_read_while_paused() {
        let c = Fake::default();
        let mut t = DamageTracker::start(&c, 1, FULL).unwrap();
        t.take(&c).unwrap();
        t.pause(&c).unwrap();
        c.queued.borrow_mut().push(SMALL);
        t.take(&c).unwrap();
        t.take(&c).unwrap();
        assert_eq!(c.read.get(), 0);
        assert_eq!(c.queued.borrow().len(), 1);
    }

    #[test]
    fn capture_works_after_pause_resume_cycles() {
        let Some((_xvfb, name)) = start_xvfb() else {
            eprintln!("skipped: could not start Xvfb");
            return;
        };
        let mut cap = X11Capture::connect(Some(&name)).expect("connect");
        assert_eq!(cap.capture().unwrap().damage, vec![FULL]);
        assert!(cap.capture().unwrap().damage.is_empty());
        for _ in 0..5 {
            cap.pause().unwrap();
            cap.resume().unwrap();
            let f = cap.capture().unwrap();
            assert_eq!(f.damage, vec![FULL]);
            assert_eq!(f.bgra.len(), 320 * 200 * 4);
            // The server's whole-window report on create must not leak into later frames.
            assert!(cap.capture().unwrap().damage.is_empty());
        }
    }

    struct Xvfb(Child);
    impl Drop for Xvfb {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Each call gets display numbers of its own: tests in one process run in parallel, and a shared
    /// display makes one test's drawing the other's damage (and a restarted display resets connections).
    static NEXT_DISPLAY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    /// Start a private Xvfb; None (test skipped) if it cannot be started.
    fn start_xvfb() -> Option<(Xvfb, String)> {
        let base = 600
            + std::process::id() % 300
            + NEXT_DISPLAY.fetch_add(10, std::sync::atomic::Ordering::Relaxed);
        for n in base..base + 5 {
            let name = format!(":{n}");
            let child = Command::new("Xvfb")
                // -noreset: without it Xvfb resets when the readiness probe disconnects (its last client), and the
                // test's own connect can land mid-reset and fail with UnexpectedEof (CI, 8 Nov).
                .args([
                    &name,
                    "-noreset",
                    "-nolisten",
                    "tcp",
                    "-screen",
                    "0",
                    "320x200x24",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let mut guard = Xvfb(child);
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if guard.0.try_wait().ok()?.is_some() {
                    break; // display number taken or Xvfb failed; try the next one
                }
                if x11rb::connect(Some(&name)).is_ok() {
                    return Some((guard, name));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        None
    }

    /// A second connection that fills a rectangle on the root; returns after the server drew it.
    struct Painter(RustConnection, u32, u32);
    impl Painter {
        fn new(name: &str) -> Self {
            let (c, n) = x11rb::connect(Some(name)).unwrap();
            let root = c.setup().roots[n].root;
            let gc = c.generate_id().unwrap();
            c.create_gc(gc, root, &CreateGCAux::new().foreground(0x00ff_0000))
                .unwrap();
            Self(c, root, gc)
        }
        fn fill(&self, x: i16) {
            let r = Rectangle {
                x,
                y: 5,
                width: 10,
                height: 10,
            };
            self.0.poly_fill_rectangle(self.1, self.2, &[r]).unwrap();
            // A round trip, so the server has drawn it (and sent the DamageNotify) before this returns: a flush
            // alone let a loaded CI runner draw it late, and `wait_damage_sees_event_queued_by_round_trip`
            // then saw no event (9 Nov, three CI failures).
            self.0.get_input_focus().unwrap().reply().unwrap();
        }
    }

    fn quiet_capture(name: &str) -> X11Capture {
        let mut cap = X11Capture::connect(Some(name)).expect("connect");
        cap.capture().unwrap();
        assert!(cap.capture().unwrap().damage.is_empty());
        cap
    }

    #[test]
    fn wait_damage_wakes_on_fill_and_keeps_damage() {
        let Some((_xvfb, name)) = start_xvfb() else {
            eprintln!("skipped: could not start Xvfb");
            return;
        };
        let mut cap = quiet_capture(&name);
        let p = Painter::new(&name);
        let t0 = Instant::now();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            p.fill(20);
            p
        });
        assert!(cap.wait_damage(Duration::from_secs(2)).unwrap());
        // Woke on the event: after the fill (100 ms in) and well before the 2 s timeout. A 105 ms bound failed
        // 28 of 100 runs under load on 4 vCPUs, so it measured the runner, not the wake.
        let woke = t0.elapsed();
        assert!(
            woke >= Duration::from_millis(90) && woke < Duration::from_secs(1),
            "{woke:?}"
        );
        h.join().unwrap();
        assert!(!cap.capture().unwrap().damage.is_empty());
    }

    #[test]
    fn wait_damage_sees_event_queued_by_round_trip() {
        let Some((_xvfb, name)) = start_xvfb() else {
            eprintln!("skipped: could not start Xvfb");
            return;
        };
        let mut cap = quiet_capture(&name);
        Painter::new(&name).fill(30);
        std::thread::sleep(Duration::from_millis(100));
        cap.conn.get_input_focus().unwrap().reply().unwrap();
        let t0 = Instant::now();
        assert!(cap.wait_damage(Duration::from_secs(1)).unwrap());
        assert!(t0.elapsed() < Duration::from_millis(5));
        assert!(!cap.capture().unwrap().damage.is_empty());
    }

    #[test]
    fn wait_damage_times_out_when_quiet_and_zero_never_blocks() {
        let Some((_xvfb, name)) = start_xvfb() else {
            eprintln!("skipped: could not start Xvfb");
            return;
        };
        let mut cap = quiet_capture(&name);
        let t0 = Instant::now();
        assert!(!cap.wait_damage(Duration::from_millis(100)).unwrap());
        assert!(t0.elapsed() >= Duration::from_millis(95));
        let t0 = Instant::now();
        assert!(!cap.wait_damage(Duration::ZERO).unwrap());
        assert!(t0.elapsed() < Duration::from_millis(5));
    }

    #[test]
    fn wait_damage_false_at_once_when_paused() {
        let Some((_xvfb, name)) = start_xvfb() else {
            eprintln!("skipped: could not start Xvfb");
            return;
        };
        let mut cap = quiet_capture(&name);
        cap.pause().unwrap();
        let t0 = Instant::now();
        assert!(!cap.wait_damage(Duration::from_secs(1)).unwrap());
        assert!(t0.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn captures_pixels_and_damage() {
        let Some((_xvfb, name)) = start_xvfb() else {
            eprintln!("skipped: could not start Xvfb");
            return;
        };
        let mut cap = X11Capture::connect(Some(&name)).expect("connect");
        let first = cap.capture().expect("first capture");
        assert_eq!((first.width, first.height), (320, 200));
        assert_eq!(first.bgra.len(), 320 * 200 * 4);
        assert_eq!(
            first.damage,
            vec![Rect {
                x: 0,
                y: 0,
                w: 320,
                h: 200
            }]
        );

        // Paint a red rectangle on the root from a second connection.
        let (c2, n) = x11rb::connect(Some(&name)).unwrap();
        let root = c2.setup().roots[n].root;
        let gc = c2.generate_id().unwrap();
        c2.create_gc(gc, root, &CreateGCAux::new().foreground(0x00ff_0000))
            .unwrap();
        c2.poly_fill_rectangle(
            root,
            gc,
            &[Rectangle {
                x: 10,
                y: 20,
                width: 30,
                height: 40,
            }],
        )
        .unwrap();
        c2.get_input_focus().unwrap().reply().unwrap(); // round trip: drawing is done

        let mut frame = cap.capture().expect("second capture");
        for _ in 0..20 {
            if !frame.damage.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
            frame = cap.capture().unwrap();
        }
        let px = (25 * 320 + 15) * 4;
        assert_eq!(&frame.bgra[px..px + 4], &[0, 0, 255, 255]);
        assert!(
            frame
                .damage
                .iter()
                .any(|r| r.x <= 10 && r.y <= 20 && r.x + r.w >= 40 && r.y + r.h >= 60)
        );
    }
}
