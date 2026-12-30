//! KMS through the `drm` crate, atomic requests through libdrm because mpv adds its plane to ours.

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::path::{Path, PathBuf};

use drm::buffer::{Buffer, DrmFourcc, DrmModifier, Handle, PlanarBuffer};
use drm::control::dumbbuffer::DumbBuffer;
use drm::control::{Device as _, Event, FbCmd2Flags, ResourceHandle, connector, crtc, framebuffer, plane};
use drm::{Device as _, DriverCapability};

use crate::backdrop::Pixels;
use crate::edid;
use crate::modes::{self, Mode, Offered, Wanted};
use crate::{Context, Result, error};

/// libdrm's `drmModeAtomicReq`, the type mpv writes into.
#[repr(C)]
pub struct RawRequest {
    _opaque: [u8; 0],
}

#[link(name = "drm")]
unsafe extern "C" {
    fn drmModeAtomicAlloc() -> *mut RawRequest;
    fn drmModeAtomicFree(request: *mut RawRequest);
    fn drmModeAtomicGetCursor(request: *mut RawRequest) -> i32;
    fn drmModeAtomicSetCursor(request: *mut RawRequest, cursor: i32);
    fn drmModeAtomicAddProperty(request: *mut RawRequest, object: u32, property: u32, value: u64) -> i32;
    fn drmModeAtomicCommit(fd: i32, request: *mut RawRequest, flags: u32, user_data: *mut c_void) -> i32;
}

const PAGE_FLIP_EVENT: u32 = 0x01;
const TEST_ONLY: u32 = 0x0100;
const NONBLOCK: u32 = 0x0200;
const ALLOW_MODESET: u32 = 0x0400;

pub struct Request(*mut RawRequest);

/// A drawn frame and the request that shows it.
pub struct Frame {
    request: Request,
    /// The UI's new picture; `None` leaves the one on screen.
    buffer: Option<gbm::BufferObject<()>>,
    /// It holds the film's plane.
    pub film: bool,
}

impl Frame {
    pub fn planes(request: Request) -> Self {
        Self { request, buffer: None, film: false }
    }
}

impl Request {
    pub fn new() -> Result<Self> {
        // SAFETY: allocation, checked for null.
        let request = unsafe { drmModeAtomicAlloc() };
        if request.is_null() { Err(error("out of memory for an atomic request")) } else { Ok(Self(request)) }
    }

    /// How many properties it sets: mpv adding its own shows.
    pub fn len(&self) -> i32 {
        // SAFETY: a live request.
        unsafe { drmModeAtomicGetCursor(self.0) }
    }

    pub fn as_ptr(&self) -> *mut RawRequest {
        self.0
    }

    pub fn truncate(&self, len: i32) {
        // SAFETY: as above; libdrm keeps what is past the cursor until something else is added.
        unsafe { drmModeAtomicSetCursor(self.0, len) }
    }

    /// Cuts the film's plane, added from `from` on, off a request the display refuses only because of it.
    pub fn cut_refused(&self, from: i32, fits: impl Fn(&Self) -> bool) -> bool {
        let all = self.len();
        if fits(self) {
            return false;
        }
        self.truncate(from);
        let without = fits(self);
        if !without {
            self.truncate(all);
        }
        without
    }

    fn set(&self, object: impl Into<u32>, properties: &Properties, name: &str, value: u64) -> Result<()> {
        let property = *properties.get(name).ok_or_else(|| error(format!("the DRM object has no {name} property")))?;
        // SAFETY: the request is live for as long as `self`.
        if unsafe { drmModeAtomicAddProperty(self.0, object.into(), property, value) } < 0 {
            return Err(error(format!("cannot add {name} to the atomic request")));
        }
        Ok(())
    }

    fn commit(&self, fd: RawFd, flags: u32) -> std::io::Result<()> {
        // SAFETY: the request is live for as long as `self`.
        match unsafe { drmModeAtomicCommit(fd, self.0, flags, std::ptr::null_mut()) } {
            0 => Ok(()),
            e => Err(std::io::Error::from_raw_os_error(-e)),
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: allocated in `new`, freed once.
        unsafe { drmModeAtomicFree(self.0) }
    }
}

type Properties = HashMap<String, u32>;

pub struct Card(File);

/// The values that switch a connector and its video plane between SDR and BT.2020.
#[derive(Clone, Copy)]
struct Colour {
    sdr: u64,
    bt2020: u64,
    bt709_video: u64,
    bt2020_video: u64,
    max_bpc: u64,
}

/// The HDR signal of a film.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Pq,
    Hlg,
}

/// What a film asks of the connector: its transfer and what its maker said of its brightness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signal {
    pub transfer: Transfer,
    /// Mastering maximum (nits) and minimum (0.0001 nits), MaxCLL and MaxFALL (nits); 0 is "not known".
    pub light: [u16; 4],
}

/// The kernel's `hdr_output_metadata`: CTA-861's static metadata, in BT.2020.
#[repr(C)]
struct Metadata {
    kind: u32,
    eotf: u8,
    descriptor: u8,
    primaries: [[u16; 2]; 3],
    white: [u16; 2],
    max_mastering: u16,
    min_mastering: u16,
    max_cll: u16,
    max_fall: u16,
}

impl Metadata {
    fn of(Signal { transfer, light: [max_mastering, min_mastering, max_cll, max_fall] }: Signal) -> Self {
        Self {
            kind: 0,
            eotf: match transfer {
                Transfer::Pq => 2,
                Transfer::Hlg => 3,
            },
            descriptor: 0,
            primaries: [[35400, 14600], [8500, 39850], [6550, 2300]],
            white: [15635, 16450],
            max_mastering,
            min_mastering,
            max_cll,
            max_fall,
        }
    }
}

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl drm::control::Device for Card {}

impl Card {
    fn properties(&self, object: impl ResourceHandle) -> Result<Properties> {
        let set = self.get_properties(object).context("reading DRM properties")?;
        let (ids, _) = set.as_props_and_values();
        ids.iter()
            .map(|&id| {
                let info = self.get_property(id).context("reading a DRM property")?;
                Ok((info.name().to_string_lossy().into_owned(), u32::from(id)))
            })
            .collect()
    }

    /// `None` when this kernel cannot switch the connector to BT.2020.
    fn colour(&self, connector: connector::Handle, video: plane::Handle) -> Option<Colour> {
        self.property(connector, "HDR_OUTPUT_METADATA")?;
        let Some((_, drm::control::property::ValueType::UnsignedRange(_, max_bpc))) = self.property(connector, "max bpc") else {
            return None;
        };
        Some(Colour {
            sdr: self.choice(connector, "Colorspace", "Default")?,
            bt2020: self.choice(connector, "Colorspace", "BT2020_RGB")?,
            bt709_video: self.choice(video, "COLOR_ENCODING", "ITU-R BT.709 YCbCr")?,
            bt2020_video: self.choice(video, "COLOR_ENCODING", "ITU-R BT.2020 YCbCr")?,
            max_bpc: max_bpc.min(12),
        })
    }

    /// The value of an enum property's choice.
    fn choice(&self, object: impl ResourceHandle, name: &str, choice: &str) -> Option<u64> {
        let (_, kind) = self.property(object, name)?;
        let drm::control::property::ValueType::Enum(values) = kind else { return None };
        let (_, choices) = values.values();
        choices.iter().find(|c| c.name().to_bytes() == choice.as_bytes()).map(|c| c.value())
    }

    fn property(&self, object: impl ResourceHandle, name: &str) -> Option<(u64, drm::control::property::ValueType)> {
        let set = self.get_properties(object).ok()?;
        let (ids, values) = set.as_props_and_values();
        ids.iter().zip(values).find_map(|(&id, &value)| {
            let info = self.get_property(id).ok()?;
            (info.name().to_bytes() == name.as_bytes()).then(|| (value, info.value_type()))
        })
    }

    /// Every connector, as it is now.
    fn connectors(&self) -> Vec<connector::Info> {
        let Ok(resources) = self.resource_handles() else { return Vec::new() };
        resources.connectors().iter().filter_map(|&c| self.get_connector(c, true).ok()).collect()
    }
}

/// The maker, product and serial number of a screen's description.
fn identity(edid: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(edid.get(8..16)?.try_into().ok()?))
}

fn plugged_in(connector: &connector::Info) -> bool {
    connector.state() == connector::State::Connected && !connector.modes().is_empty()
}

/// Which of the connectors to drive: the one in use while it has a screen, else another that does.
fn pick<T>(connectors: &[T], in_use: impl Fn(&T) -> bool, plugged: impl Fn(&T) -> bool) -> Option<&T> {
    connectors
        .iter()
        .find(|c| in_use(c) && plugged(c))
        .or_else(|| connectors.iter().find(|c| plugged(c)))
        .or_else(|| connectors.iter().find(|c| in_use(c)))
        .or_else(|| connectors.first())
}

fn mode_of(raw: &drm::control::Mode) -> Mode {
    let ((width, height), (_, _, htotal), (_, _, vtotal)) = (raw.size(), raw.hsync(), raw.vsync());
    let refresh = f64::from(raw.clock()) * 1000.0 / (f64::from(htotal) * f64::from(vtotal));
    Mode { width: width.into(), height: height.into(), refresh }
}

/// The CEA timings of 1080p60 and 720p60, for a screen that describes itself too badly to offer them.
fn standard_modes() -> [drm::control::Mode; 2] {
    let timings = |clock, h: [u16; 4], v: [u16; 4], vic: &[u8]| {
        let mut name = [0; 32];
        name.iter_mut().zip(vic).for_each(|(to, &from)| *to = from as _);
        drm::control::Mode::from(drm_ffi::drm_sys::drm_mode_modeinfo {
            clock,
            hdisplay: h[0],
            hsync_start: h[1],
            hsync_end: h[2],
            htotal: h[3],
            vdisplay: v[0],
            vsync_start: v[1],
            vsync_end: v[2],
            vtotal: v[3],
            vrefresh: 60,
            // Both syncs positive.
            flags: 0x1 | 0x4,
            name,
            ..Default::default()
        })
    };
    [
        timings(148_500, [1920, 2008, 2052, 2200], [1080, 1084, 1089, 1125], b"1920x1080"),
        timings(74_250, [1280, 1390, 1430, 1650], [720, 725, 730, 750], b"1280x720"),
    ]
}

/// The modes worth setting: whole images, of 720 lines at least.
fn usable(connector: &connector::Info) -> Vec<drm::control::Mode> {
    worth(connector.modes())
}

/// The modes to choose from: the screen's own, or the standard ones when it has not described itself.
fn worth(modes: &[drm::control::Mode]) -> Vec<drm::control::Mode> {
    // With no description the kernel makes up modes of 1024x768 at most, none preferred.
    if !modes.iter().any(|m| preferred(m) || m.size().0 > 1024 || m.size().1 > 768) {
        return standard_modes().into();
    }
    let whole = |m: &&drm::control::Mode| !m.flags().contains(drm::control::ModeFlags::INTERLACE);
    let large: Vec<_> = modes.iter().filter(|m| whole(m) && m.size().1 >= 720).copied().collect();
    if !large.is_empty() {
        return large;
    }
    let small: Vec<_> = modes.iter().filter(whole).copied().collect();
    if small.is_empty() { modes.to_vec() } else { small }
}

fn offered(modes: &[drm::control::Mode]) -> Vec<Offered> {
    modes.iter().map(|m| Offered { mode: mode_of(m), preferred: preferred(m) }).collect()
}

/// The size the UI is drawn at: the shape of the screen around 1920x1080, with no more pixels than
/// the screen has, nor than `lines` make.
fn ui_size(mode: &Mode, lines: u32) -> (u32, u32) {
    let scale = (f64::from(mode.width) / 1920.0).min(f64::from(mode.height) / 1080.0);
    let drawn = scale.min(f64::from(lines) / 1080.0).min(1.0);
    let side = |pixels: u32| (f64::from(pixels) / scale * drawn / 2.0).round() as u32 * 2;
    (side(mode.width), side(mode.height))
}

/// A still picture the display reads by itself.
pub struct Picture {
    buffer: DumbBuffer,
    framebuffer: framebuffer::Handle,
}

/// A buffer of one plane without modifier: the crate has no way of its own that takes any colour order.
struct Plain<'a, B>(&'a B);

impl<B: Buffer> PlanarBuffer for Plain<'_, B> {
    fn size(&self) -> (u32, u32) {
        self.0.size()
    }

    fn format(&self) -> DrmFourcc {
        self.0.format()
    }

    fn modifier(&self) -> Option<DrmModifier> {
        None
    }

    fn pitches(&self) -> [u32; 4] {
        [self.0.pitch(), 0, 0, 0]
    }

    fn handles(&self) -> [Option<Handle>; 4] {
        [Some(self.0.handle()), None, None, None]
    }

    fn offsets(&self) -> [u32; 4] {
        [0; 4]
    }
}

struct Plane {
    handle: plane::Handle,
    properties: Properties,
}

/// The connector in use and what drives it. Without a screen it stays on the last one.
struct Link {
    connector: connector::Handle,
    crtc: crtc::Handle,
    connector_properties: Properties,
    crtc_properties: Properties,
    /// The UI's: the highest of three overlays, or the primary when the GPU draws everything on one plane.
    ui: Plane,
    /// The two of the backdrop, the lowest first; none on one plane.
    backdrop: Option<[Plane; 2]>,
    /// The bottom plane, which mpv puts the video on when the UI has its own.
    primary: plane::Handle,
    /// Every plane our CRTC can use, to switch off what the console left.
    planes: Vec<Plane>,
    /// The number of the HDMI port in use, from 1.
    hdmi: Option<u32>,
    /// What the screen offers; empty while nothing is plugged in.
    modes: Vec<drm::control::Mode>,
    /// `None` while nothing is plugged in.
    raw_mode: Option<drm::control::Mode>,
    /// What both the screen and the kernel can do of HDR.
    hdr: bool,
    colour: Option<Colour>,
    mode: Mode,
    /// Tells this screen from another, from its own description.
    tv: Option<u64>,
}

impl Link {
    /// `last` is the mode to keep the UI laid out for while nothing is plugged in.
    fn new(card: &Card, connector: &connector::Info, refused: &[drm::control::Mode], wanted: Wanted, last: Mode) -> Result<Self> {
        let resources = card.resource_handles().context("DRM resources")?;
        let encoders: Vec<_> = connector.encoders().iter().filter_map(|&e| card.get_encoder(e).ok()).collect();
        // Keep the CRTC the console uses, else the first one the encoder accepts.
        let crtc = connector
            .current_encoder()
            .and_then(|e| card.get_encoder(e).ok())
            .and_then(|e| e.crtc())
            .or_else(|| encoders.iter().find_map(|e| resources.filter_crtcs(e.possible_crtcs()).first().copied()))
            .ok_or_else(|| error("no CRTC for the connector"))?;

        let mut planes = Vec::new();
        let mut overlays = Vec::new();
        let mut primary = None;
        for handle in card.plane_handles().context("DRM planes")? {
            let info = card.get_plane(handle).context("DRM plane")?;
            if !resources.filter_crtcs(info.possible_crtcs()).contains(&crtc) {
                continue;
            }
            let properties = card.properties(handle)?;
            // Ours are overlays whose depth can be set: the video goes on the primary, which is at the bottom.
            let kind = card.property(handle, "type").map(|p| p.0);
            if primary.is_none() && kind == Some(drm::control::PlaneType::Primary as u64) {
                primary = Some(handle);
            }
            if overlays.len() < 3
                && kind == Some(drm::control::PlaneType::Overlay as u64)
                && info.formats().contains(&(gbm::Format::Argb8888 as u32))
                && let Some((_, drm::control::property::ValueType::UnsignedRange(min, max))) = card.property(handle, "zpos")
                && max > min + 2
            {
                overlays.push(Plane { handle, properties: properties.clone() });
            }
            planes.push(Plane { handle, properties });
        }

        let primary = primary.ok_or_else(|| error("no primary plane"))?;
        // No decoder of a PC gives mpv a picture that a plane takes.
        let layers = <[Plane; 3]>::try_from(overlays).ok().filter(|_| cfg!(not(target_arch = "x86_64")));
        let (ui, backdrop) = match layers {
            Some([lower, upper, ui]) => (ui, Some([lower, upper])),
            None => (Plane { handle: primary, properties: card.properties(primary)? }, None),
        };

        let modes = if plugged_in(connector) { left(&usable(connector), refused) } else { Vec::new() };
        let colour = card.colour(connector.handle(), primary);
        let described = card.property(connector.handle(), "EDID").and_then(|(blob, _)| card.get_property_blob(blob).ok());
        let described = described.filter(|_| plugged_in(connector));
        let tv = described.as_deref().and_then(identity);
        let hdr = described.filter(|_| colour.is_some()).is_some_and(|e| edid::hdr(&e));
        let raw_mode = modes::choose(&offered(&modes), tv, wanted).map(|i| modes[i]);
        Ok(Self {
            connector: connector.handle(),
            crtc,
            connector_properties: card.properties(connector.handle())?,
            crtc_properties: card.properties(crtc)?,
            ui,
            backdrop,
            primary,
            planes,
            hdmi: (connector.interface() == connector::Interface::HDMIA).then(|| connector.interface_id()),
            modes,
            raw_mode,
            hdr,
            colour,
            mode: raw_mode.as_ref().map_or(last, mode_of),
            tv,
        })
    }

    /// The size the UI is drawn at. A primary plane may not scale: on one plane it is the mode's.
    fn ui_size(&self, lines: u32) -> (u32, u32) {
        if self.backdrop.is_some() { ui_size(&self.mode, lines) } else { (self.mode.width, self.mode.height) }
    }

    /// The format of the UI's picture: see-through over other planes only, which not every primary plane takes.
    fn format(&self) -> gbm::Format {
        if self.backdrop.is_some() { gbm::Format::Argb8888 } else { gbm::Format::Xrgb8888 }
    }
}

/// What the video is laid out for: the CRTC and the size of its picture.
pub type Geometry = (u32, u32, u32);

/// What the screen offers, what it shows and which one it is.
pub(crate) type Modes = (Vec<Offered>, Mode, Option<u64>);

pub struct Output {
    pub card: Card,
    link: Link,
    /// The modes the display would not set on this screen.
    refused: Vec<drm::control::Mode>,
    /// The graphics driver cannot convert the UI, so no HDR signal is sent.
    pub(crate) sdr_only: bool,
    wanted: Wanted,
    mode_blob: u64,
    metadata_blob: u64,
    /// The HDR signal the display is set to.
    signal: Option<Signal>,
    modeset: bool,
    pub ui_size: (u32, u32),
    /// The most lines the UI is drawn with on this board.
    ui_lines: u32,
    surface: Option<gbm::Surface<()>>,
    framebuffers: HashMap<u32, framebuffer::Handle>,
    shown: Option<gbm::BufferObject<()>>,
    flipping: Option<gbm::BufferObject<()>>,
    pub gbm: gbm::Device<std::os::fd::OwnedFd>,
}

/// What the connector carries of a film's signal: only on the screen HDR was turned on for, if it takes it.
fn carried(signal: Option<Signal>, wanted: Wanted, tv: Option<u64>, hdr: bool) -> Option<Signal> {
    signal.filter(|_| hdr && wanted.hdr_on(tv))
}

fn preferred(mode: &drm::control::Mode) -> bool {
    mode.mode_type().contains(drm::control::ModeTypeFlags::PREFERRED)
}

/// What is still worth trying; everything again rather than nothing.
fn left<T: Copy + PartialEq>(offered: &[T], refused: &[T]) -> Vec<T> {
    let left: Vec<T> = offered.iter().copied().filter(|m| !refused.contains(m)).collect();
    if left.is_empty() { offered.to_vec() } else { left }
}

fn surface(gbm: &gbm::Device<std::os::fd::OwnedFd>, format: gbm::Format, (width, height): (u32, u32)) -> Result<gbm::Surface<()>> {
    gbm.create_surface(width, height, format, gbm::BufferObjectFlags::SCANOUT | gbm::BufferObjectFlags::RENDERING).context("GBM surface")
}

impl Output {
    /// Takes the card even with no screen plugged in.
    pub fn open(path: Option<&Path>, ui_lines: u32) -> Result<Self> {
        let candidates: Vec<PathBuf> = match path {
            Some(path) => vec![path.into()],
            None => (0..8).map(|n| PathBuf::from(format!("/dev/dri/card{n}"))).filter(|p| p.exists()).collect(),
        };
        let cards: Vec<(Card, Vec<connector::Info>)> = candidates
            .iter()
            .filter_map(|path| {
                let card = Card(OpenOptions::new().read(true).write(true).open(path).ok()?);
                let connectors = card.connectors();
                (!connectors.is_empty()).then_some((card, connectors))
            })
            .collect();
        let at = cards.iter().position(|(_, connectors)| connectors.iter().any(plugged_in)).unwrap_or(0);
        let (card, connectors) = cards
            .into_iter()
            .nth(at)
            .ok_or_else(|| error(format!("no display card among {candidates:?} (is the user in the video group?)")))?;
        card.acquire_master_lock().context("cannot take the display, another program holds it")?;
        card.set_client_capability(drm::ClientCapability::UniversalPlanes, true).context("universal planes")?;
        card.set_client_capability(drm::ClientCapability::Atomic, true).context("atomic modesetting")?;

        let connector = pick(&connectors, |_| false, plugged_in).ok_or_else(|| error("no connector"))?;
        let link = Link::new(&card, connector, &[], Wanted::default(), Mode::NONE)?;
        let ui_size = link.ui_size(ui_lines);

        let gbm = gbm::Device::new(card.as_fd().try_clone_to_owned().context("duplicating the DRM fd")?).context("GBM device")?;
        let surface = surface(&gbm, link.format(), ui_size)?;
        Ok(Self {
            card,
            link,
            refused: Vec::new(),
            sdr_only: false,
            wanted: Wanted::default(),
            mode_blob: 0,
            metadata_blob: 0,
            signal: None,
            modeset: true,
            ui_size,
            ui_lines,
            surface: Some(surface),
            framebuffers: HashMap::new(),
            shown: None,
            flipping: None,
            gbm,
        })
    }

    pub fn plugged(&self) -> bool {
        self.link.raw_mode.is_some()
    }

    /// The film, the backdrop and the UI each have a plane; else the GPU draws them all on one.
    pub fn layered(&self) -> bool {
        self.link.backdrop.is_some()
    }

    pub fn format(&self) -> gbm::Format {
        self.link.format()
    }

    pub fn crtc(&self) -> u32 {
        self.link.crtc.into()
    }

    pub fn connector(&self) -> u32 {
        self.link.connector.into()
    }

    pub fn hdmi(&self) -> Option<u32> {
        self.link.hdmi
    }

    /// The CRTC and picture size the next commit leaves on screen.
    pub fn geometry(&self) -> Geometry {
        (self.crtc(), self.link.mode.width, self.link.mode.height)
    }

    /// The same, as the display is right now.
    pub fn current_geometry(&self) -> Geometry {
        let mode = self.card.get_crtc(self.link.crtc).ok().and_then(|c| c.mode());
        let (width, height) = mode.map_or((0, 0), |m| m.size());
        (self.crtc(), width.into(), height.into())
    }

    /// Looks at the connectors again after a hotplug; true when what drives the display changed.
    pub fn probe(&mut self) -> Result<bool> {
        let connectors = self.card.connectors();
        let in_use = self.link.connector;
        let Some(connector) = pick(&connectors, |c| c.handle() == in_use, plugged_in) else { return Ok(false) };
        // Another screen, or none: it has refused nothing yet.
        if connector.handle() != in_use || !plugged_in(connector) {
            self.refused.clear();
        }
        let link = Link::new(&self.card, connector, &self.refused, self.wanted, self.link.mode)?;
        let moved = link.connector != self.link.connector || link.raw_mode != self.link.raw_mode;
        // Another TV, or other things it takes: read even when the mode stays.
        let told = moved || link.tv != self.link.tv || link.modes != self.link.modes || link.hdr != self.link.hdr;
        if !told || (!self.plugged() && link.raw_mode.is_none()) {
            return Ok(false);
        }
        if self.plugged() && (link.raw_mode.is_none() || link.crtc != self.link.crtc) {
            self.blank();
        }
        let before = self.signal();
        self.link = link;
        // A screen that no longer takes the signal would go on getting it.
        self.modeset |= moved || self.signal() != before;
        Ok(true)
    }

    /// The screen has sent its description, or there is none. Its preferred mode may be one we cannot drive.
    pub fn described(&self) -> bool {
        !self.plugged() || self.link.tv.is_some()
    }

    /// The screen takes HDR10 and HLG, whether or not it was turned on for it.
    pub fn offers_hdr(&self) -> bool {
        self.link.hdr && !self.sdr_only
    }

    /// The signal the display is set to.
    pub(crate) fn signal(&self) -> Option<Signal> {
        carried(self.signal, self.wanted, self.link.tv, self.offers_hdr())
    }

    /// Back to SDR; true when that changes the signal.
    pub fn drop_signal(&mut self) -> bool {
        let dropped = self.signal().is_some();
        self.signal = None;
        self.modeset |= dropped;
        dropped
    }

    /// A picture of the UI is on screen, or on its way.
    pub fn showing(&self) -> bool {
        self.shown.is_some() || self.flipping.is_some()
    }

    /// The next commit sets the mode.
    pub fn setting_mode(&self) -> bool {
        self.modeset && self.plugged()
    }

    /// Every mode of the screen, and the one in use.
    pub fn modes(&self) -> Modes {
        (offered(&self.link.modes), self.link.mode, self.link.tv)
    }

    /// Follows what is asked; true when that is another mode than the one set.
    pub fn ask(&mut self, wanted: Wanted, signal: Option<Signal>) -> bool {
        let before = self.signal();
        (self.wanted, self.signal) = (wanted, signal);
        let chosen = modes::choose(&offered(&self.link.modes), self.link.tv, wanted).map(|i| self.link.modes[i]);
        let moves = chosen.is_some() && chosen != self.link.raw_mode;
        if moves {
            self.link.raw_mode = chosen;
            self.link.mode = chosen.as_ref().map_or(self.link.mode, mode_of);
        }
        // Both, so that one change of the display carries them.
        let changes = moves || self.signal() != before;
        self.modeset |= changes;
        changes
    }

    /// Gives up a mode the display refused to set; false when there is no other.
    pub fn refuse(&mut self) -> bool {
        if !self.setting_mode() || self.link.modes.len() < 2 {
            return false;
        }
        self.refused.extend(self.link.raw_mode);
        // Automatic went past 1080p and was refused: the others past it will not do better.
        let own = self.wanted.chosen.is_none_or(|c| Some(c.0) != self.link.tv);
        if own && self.link.raw_mode.is_some_and(|m| !mode_of(&m).modest()) {
            self.refused.extend(self.link.modes.iter().filter(|m| !mode_of(m).modest()));
        }
        self.link.modes = left(&self.link.modes, &self.refused);
        self.link.raw_mode = None;
        self.ask(self.wanted, self.signal)
    }

    /// Sets the mode again with the next commit, after [`Output::blank`].
    pub fn wake(&mut self) {
        self.modeset = true;
    }

    /// The size the UI should now be drawn at, when a new screen has another shape.
    pub fn new_ui_size(&self) -> Option<(u32, u32)> {
        Some(self.link.ui_size(self.ui_lines)).filter(|&size| size != self.ui_size)
    }

    /// Replaces the UI's buffers; the EGL surface over the old ones must be gone.
    pub fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        self.drop_buffers();
        self.surface = Some(surface(&self.gbm, self.format(), size)?);
        self.ui_size = size;
        Ok(())
    }

    fn drop_buffers(&mut self) {
        self.flipping = None;
        self.shown = None;
        self.surface = None;
        for (_, framebuffer) in self.framebuffers.drain() {
            let _ = self.card.destroy_framebuffer(framebuffer);
        }
    }

    pub fn fd(&self) -> RawFd {
        self.card.0.as_raw_fd()
    }

    pub fn surface(&self) -> &gbm::Surface<()> {
        self.surface.as_ref().expect("surface lives until drop")
    }

    /// Puts the frame just swapped on the UI plane, in the request that may already hold mpv's video plane.
    pub fn frame(&mut self, request: Request, video_off: bool) -> Result<Frame> {
        // SAFETY: called exactly once after each `eglSwapBuffers`.
        let buffer = unsafe { self.surface().lock_front_buffer() }.context("locking the front buffer")?;
        let framebuffer = self.framebuffer(&buffer)?;
        self.fill(&request, &self.link.ui, self.layered().then_some(3), framebuffer, self.ui_size, 0.0)?;
        if video_off
            && self.layered()
            && let Some(video) = self.link.planes.iter().find(|p| p.handle == self.link.primary)
        {
            request.set(video.handle, &video.properties, "FB_ID", 0)?;
            request.set(video.handle, &video.properties, "CRTC_ID", 0)?;
        }
        Ok(Frame { request, buffer: Some(buffer), film: false })
    }

    /// Names the screen in a frame that may move nothing: the kernel refuses a flip that names none.
    pub fn keep_ui(&self, request: &Request) -> Result<()> {
        let ui = &self.link.ui;
        request.set(ui.handle, &ui.properties, "CRTC_ID", self.crtc().into())
    }

    /// Puts a framebuffer on one of our planes, over the whole screen; `zoom` cuts its edges off.
    /// `depth` is for overlays: the primary is at 0.
    fn fill(
        &self,
        request: &Request,
        plane: &Plane,
        depth: Option<u64>,
        framebuffer: framebuffer::Handle,
        size: (u32, u32),
        zoom: f64,
    ) -> Result<()> {
        // Source sizes are in 16.16 fixed point.
        let part = |side: u32| (f64::from(side) / (1.0 + zoom) * 65536.0) as u64;
        let edge = |side: u32| ((u64::from(side) << 16) - part(side)) / 2;
        for (name, value) in [
            ("FB_ID", u32::from(framebuffer).into()),
            ("CRTC_ID", self.crtc().into()),
            ("SRC_X", edge(size.0)),
            ("SRC_Y", edge(size.1)),
            ("SRC_W", part(size.0)),
            ("SRC_H", part(size.1)),
            ("CRTC_X", 0),
            ("CRTC_Y", 0),
            ("CRTC_W", self.link.mode.width.into()),
            ("CRTC_H", self.link.mode.height.into()),
        ] {
            request.set(plane.handle, &plane.properties, name, value)?;
        }
        depth.map_or(Ok(()), |depth| request.set(plane.handle, &plane.properties, "zpos", depth))
    }

    /// Copies pixels where the display can read them.
    pub fn picture(&self, pixels: &Pixels) -> Result<Picture> {
        let mut buffer =
            self.card.create_dumb_buffer((pixels.width(), pixels.height()), DrmFourcc::Xbgr8888, 32).context("picture buffer")?;
        let framebuffer = self.fill_picture(&mut buffer, pixels).inspect_err(|_| {
            let _ = self.card.destroy_dumb_buffer(buffer);
        })?;
        Ok(Picture { buffer, framebuffer })
    }

    fn fill_picture(&self, buffer: &mut DumbBuffer, pixels: &Pixels) -> Result<framebuffer::Handle> {
        let pitch = buffer.pitch() as usize;
        let row = pixels.width() as usize * 4;
        {
            let mut map = self.card.map_dumb_buffer(buffer).context("mapping a picture")?;
            for (to, from) in map.chunks_mut(pitch).zip(pixels.as_bytes().chunks(row)) {
                to[..row].copy_from_slice(from);
            }
        }
        self.card.add_planar_framebuffer(&Plain(buffer), FbCmd2Flags::empty()).context("framebuffer for a picture")
    }

    pub fn free(&self, picture: &Picture) {
        let _ = self.card.destroy_framebuffer(picture.framebuffer);
        let _ = self.card.destroy_dumb_buffer(picture.buffer);
    }

    /// Puts a picture on the backdrop's plane `layer`, 0 or 1, or empties it.
    pub fn place(&self, request: &Request, layer: usize, picture: Option<&Picture>, alpha: f64, zoom: f64) -> Result<()> {
        let Some(plane) = self.link.backdrop.as_ref().map(|planes| &planes[layer]) else { return Ok(()) };
        // Its pixels are SDR and go to the display as they are: nothing shows rather than wrong colours.
        let Some(picture) = picture.filter(|_| self.signal().is_none()) else {
            request.set(plane.handle, &plane.properties, "FB_ID", 0)?;
            return request.set(plane.handle, &plane.properties, "CRTC_ID", 0);
        };
        request.set(plane.handle, &plane.properties, "alpha", (alpha * 65535.0) as u64)?;
        self.fill(request, plane, Some(layer as u64 + 1), picture.framebuffer, picture.buffer.size(), zoom)
    }

    /// Whether the display would take this change, asked without making it.
    pub fn fits(&self, request: &Request) -> bool {
        request.commit(self.fd(), TEST_ONLY).is_ok()
    }

    /// Asks the display to show a frame at the next vertical blank.
    /// True when the commit set the mode, which it waited for.
    pub fn commit(&mut self, frame: Frame) -> Result<bool> {
        let mut flags = PAGE_FLIP_EVENT | NONBLOCK;
        if self.modeset {
            flags = PAGE_FLIP_EVENT | ALLOW_MODESET;
            self.add_modeset(&frame.request)?;
        }
        let mode = self.link.mode;
        frame.request.commit(self.fd(), flags).context(&format!("atomic commit at {}x{}@{:.2}", mode.width, mode.height, mode.refresh))?;
        self.flipping = frame.buffer;
        Ok(std::mem::take(&mut self.modeset))
    }

    fn add_modeset(&mut self, request: &Request) -> Result<()> {
        let raw_mode = self.link.raw_mode.ok_or_else(|| error("no screen to set a mode on"))?;
        let blob = self.card.create_property_blob(&raw_mode).context("mode blob")?;
        if self.mode_blob != 0 {
            let _ = self.card.destroy_property_blob(self.mode_blob);
        }
        self.mode_blob = blob.into();
        let signal = self.signal();
        if self.metadata_blob != 0 {
            let _ = self.card.destroy_property_blob(std::mem::take(&mut self.metadata_blob));
        }
        if let Some(signal) = signal.filter(|_| self.link.colour.is_some()) {
            self.metadata_blob = self.card.create_property_blob(&Metadata::of(signal)).context("HDR metadata blob")?.into();
        }
        self.add_colour(request, signal.is_some())?;
        let link = &self.link;
        request.set(link.connector, &link.connector_properties, "CRTC_ID", self.crtc().into())?;
        request.set(link.crtc, &link.crtc_properties, "MODE_ID", self.mode_blob)?;
        request.set(link.crtc, &link.crtc_properties, "ACTIVE", 1)?;
        Ok(())
    }

    /// The connector's and the video plane's colours, as HDR with the blob of the last metadata, or SDR.
    fn add_colour(&self, request: &Request, hdr: bool) -> Result<()> {
        let link = &self.link;
        let Some(colour) = link.colour else { return Ok(()) };
        let (space, depth, video) =
            if hdr { (colour.bt2020, colour.max_bpc, colour.bt2020_video) } else { (colour.sdr, 8, colour.bt709_video) };
        let connector = &link.connector_properties;
        request.set(link.connector, connector, "HDR_OUTPUT_METADATA", self.metadata_blob)?;
        request.set(link.connector, connector, "Colorspace", space)?;
        request.set(link.connector, connector, "max bpc", depth)?;
        if let Some(plane) = link.planes.iter().find(|p| p.handle == link.primary) {
            request.set(plane.handle, &plane.properties, "COLOR_ENCODING", video)?;
        }
        Ok(())
    }

    fn framebuffer(&mut self, buffer: &gbm::BufferObject<()>) -> Result<framebuffer::Handle> {
        // SAFETY: a GBM buffer's handle union is read as the u32 GEM handle.
        let key = unsafe { buffer.handle().u32_ };
        if let Some(&framebuffer) = self.framebuffers.get(&key) {
            return Ok(framebuffer);
        }
        // Old Radeon cards and virtual ones refuse modifiers, and find the layout by themselves.
        let takes = self.card.get_driver_capability(DriverCapability::AddFB2Modifiers).is_ok_and(|on| on == 1);
        let framebuffer = match PlanarBuffer::modifier(buffer) {
            Some(m) if m != DrmModifier::Invalid && takes => self.card.add_planar_framebuffer(buffer, FbCmd2Flags::MODIFIERS),
            _ => self.card.add_planar_framebuffer(&Plain(buffer), FbCmd2Flags::empty()),
        }
        .context("framebuffer for the UI")?;
        self.framebuffers.insert(key, framebuffer);
        Ok(framebuffer)
    }

    /// Reads the DRM events; true when our flip is done, which frees the previous buffer.
    pub fn flipped(&mut self) -> Result<bool> {
        let flipped = self.card.receive_events().context("DRM events")?.any(|e| matches!(e, Event::PageFlip(_)));
        if flipped {
            self.landed();
        }
        Ok(flipped)
    }

    /// The frame on its way is taken as shown.
    pub fn landed(&mut self) {
        if let Some(buffer) = self.flipping.take() {
            self.shown = Some(buffer);
        }
    }

    /// Takes back the modes given up on, a film's load being a usual cause; true when there were some.
    pub fn forgive(&mut self) -> bool {
        !std::mem::take(&mut self.refused).is_empty()
    }

    /// False once replacing the UI's buffers failed: nothing can be drawn any more.
    pub fn has_surface(&self) -> bool {
        self.surface.is_some()
    }

    /// Switches off what the console or the last mode left, before mpv puts the film in the same request.
    pub fn leftovers_off(&self, request: &Request) -> Result<()> {
        for plane in &self.link.planes {
            let ours = self.card.get_plane(plane.handle).context("DRM plane")?.crtc() == Some(self.link.crtc);
            let kept = self.link.backdrop.iter().flatten().chain([&self.link.ui]).any(|p| p.handle == plane.handle);
            if ours && !kept {
                request.set(plane.handle, &plane.properties, "FB_ID", 0)?;
                request.set(plane.handle, &plane.properties, "CRTC_ID", 0)?;
            }
        }
        Ok(())
    }

    fn planes_off(&self, request: &Request) -> Result<()> {
        for plane in &self.link.planes {
            if self.card.get_plane(plane.handle).context("DRM plane")?.crtc() == Some(self.link.crtc) {
                request.set(plane.handle, &plane.properties, "FB_ID", 0)?;
                request.set(plane.handle, &plane.properties, "CRTC_ID", 0)?;
            }
        }
        Ok(())
    }

    pub fn disable(&mut self) {
        // The connector keeps its signal once the app is gone: back to SDR first.
        let hdr = self.metadata_blob != 0;
        if hdr {
            let _ = self.card.destroy_property_blob(std::mem::take(&mut self.metadata_blob));
        }
        let off = || -> Result<()> {
            let request = Request::new()?;
            self.planes_off(&request)?;
            if hdr {
                self.add_colour(&request, false)?;
            }
            request.commit(self.fd(), if hdr { ALLOW_MODESET } else { 0 }).context("switching the planes off")
        };
        if let Err(e) = off() {
            eprintln!("screen: {e}");
        }
    }

    /// Switches the whole pipe off.
    pub fn blank(&self) {
        let off = || -> Result<()> {
            let request = Request::new()?;
            let link = &self.link;
            self.planes_off(&request)?;
            request.set(link.connector, &link.connector_properties, "CRTC_ID", 0)?;
            request.set(link.crtc, &link.crtc_properties, "MODE_ID", 0)?;
            request.set(link.crtc, &link.crtc_properties, "ACTIVE", 0)?;
            request.commit(self.fd(), ALLOW_MODESET).context("switching the display off")
        };
        if let Err(e) = off() {
            eprintln!("screen: {e}");
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.drop_buffers();
    }
}

#[cfg(test)]
mod tests {
    use super::{Mode, left, mode_of, pick, standard_modes, ui_size, worth};

    #[test]
    fn only_a_film_plane_that_is_refused_is_cut() {
        let request = super::Request::new().unwrap();
        let properties = [("FB_ID".to_string(), 1)].into();
        let add = |plane: u32| request.set(plane, &properties, "FB_ID", 1).unwrap();
        add(1);
        let from = request.len();
        add(2);
        let all = request.len();
        assert!(!request.cut_refused(from, |_| true), "it fits");
        assert!(!request.cut_refused(from, |_| false), "refused without it too: not the film's fault");
        assert_eq!(request.len(), all);
        assert!(request.cut_refused(from, |r| r.len() == from));
        assert_eq!(request.len(), from);
    }

    #[test]
    fn the_metadata_is_the_size_the_kernel_reads() {
        assert_eq!(std::mem::size_of::<super::Metadata>(), 32);
    }

    #[test]
    fn a_screen_that_no_longer_takes_hdr_gets_none() {
        use super::{Signal, Transfer::Pq, Wanted, carried};
        let wanted = Wanted { hdr: Some(7), ..Wanted::default() };
        let pq = Some(Signal { transfer: Pq, light: [0; 4] });
        assert_eq!(carried(pq, wanted, Some(7), true), pq);
        // What it takes changed, or another screen: the signal differs, so the mode is set again.
        assert_eq!(carried(pq, wanted, Some(7), false), None);
        assert_eq!(carried(pq, wanted, Some(8), true), None);
    }

    #[test]
    fn a_refused_mode_stays_out() {
        assert_eq!(left(&["a", "b", "c"], &["a", "b"]), ["c"]);
        assert_eq!(left(&["a"], &["a"]), ["a"]);
    }

    #[test]
    fn the_standard_modes_are_sixty_hertz() {
        let [full, small] = standard_modes();
        assert_eq!((mode_of(&full).key(), mode_of(&small).key()), ((1920, 1080, 6000), (1280, 720, 6000)));
    }

    #[test]
    fn an_undescribed_screen_gets_the_standard_modes() {
        let made_up = |hdisplay, vdisplay| {
            let info = drm_ffi::drm_sys::drm_mode_modeinfo { hdisplay, vdisplay, ..Default::default() };
            ::drm::control::Mode::from(info)
        };
        assert_eq!(worth(&[made_up(1024, 768), made_up(800, 600)]), standard_modes());
        assert_eq!(worth(&[made_up(1280, 1024)]), [made_up(1280, 1024)]);
    }

    #[test]
    fn the_screen_in_use_is_kept_until_it_goes() {
        // (port, in use, plugged)
        let port = |ports: &[(u8, bool, bool)]| pick(ports, |p| p.1, |p| p.2).map(|p| p.0);
        assert_eq!(port(&[(1, false, true), (2, true, true)]), Some(2));
        assert_eq!(port(&[(1, false, true), (2, true, false)]), Some(1));
        assert_eq!(port(&[(1, false, false), (2, true, false)]), Some(2));
        assert_eq!(port(&[(1, false, false), (2, false, false)]), Some(1));
        assert_eq!(port(&[]), None);
    }

    #[test]
    fn the_ui_takes_the_shape_of_the_screen() {
        let at = |lines, width, height| ui_size(&Mode { width, height, refresh: 60.0 }, lines);
        let size = |width, height| at(1080, width, height);
        assert_eq!([size(3840, 2160), size(3440, 1440), size(1920, 1200)], [(1920, 1080), (2580, 1080), (1920, 1200)]);
        assert_eq!([size(1280, 720), size(1366, 768), size(1280, 1024)], [(1280, 720), (1366, 768), (1280, 1024)]);
        assert_eq!([at(720, 1920, 1080), at(720, 3440, 1440), at(720, 1280, 720)], [(1280, 720), (1720, 720), (1280, 720)]);
    }
}
