//! KMS through the `drm` crate, atomic requests through libdrm because mpv adds its plane to ours.

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::path::{Path, PathBuf};

use drm::Device as _;
use drm::buffer::PlanarBuffer;
use drm::control::{Device as _, Event, FbCmd2Flags, ResourceHandle, connector, crtc, framebuffer, plane};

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
    fn drmModeAtomicAddProperty(request: *mut RawRequest, object: u32, property: u32, value: u64) -> i32;
    fn drmModeAtomicCommit(fd: i32, request: *mut RawRequest, flags: u32, user_data: *mut c_void) -> i32;
}

const PAGE_FLIP_EVENT: u32 = 0x01;
const NONBLOCK: u32 = 0x0200;
const ALLOW_MODESET: u32 = 0x0400;

pub struct Request(*mut RawRequest);

/// A drawn frame and the request that shows it.
pub struct Frame {
    request: Request,
    buffer: gbm::BufferObject<()>,
}

impl Request {
    pub fn new() -> Result<Self> {
        // SAFETY: allocation, checked for null.
        let request = unsafe { drmModeAtomicAlloc() };
        if request.is_null() { Err(error("out of memory for an atomic request")) } else { Ok(Self(request)) }
    }

    pub fn as_ptr(&self) -> *mut RawRequest {
        self.0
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

    fn property(&self, object: impl ResourceHandle, name: &str) -> Option<(u64, drm::control::property::ValueType)> {
        let set = self.get_properties(object).ok()?;
        let (ids, values) = set.as_props_and_values();
        ids.iter().zip(values).find_map(|(&id, &value)| {
            let info = self.get_property(id).ok()?;
            (info.name().to_bytes() == name.as_bytes()).then(|| (value, info.value_type()))
        })
    }

    fn connected(&self) -> Option<connector::Info> {
        let resources = self.resource_handles().ok()?;
        resources
            .connectors()
            .iter()
            .filter_map(|&c| self.get_connector(c, true).ok())
            .find(|c| c.state() == connector::State::Connected && !c.modes().is_empty())
    }
}

#[derive(Clone, Copy)]
struct Mode {
    width: u32,
    height: u32,
    refresh: f64,
}

/// Largest centred rectangle of the screen with the UI's shape, as x, y, width, height.
fn fit((width, height): (u32, u32), (screen_width, screen_height): (u32, u32)) -> [u32; 4] {
    let ratio = (f64::from(screen_width) / f64::from(width)).min(f64::from(screen_height) / f64::from(height));
    let (w, h) = ((f64::from(width) * ratio) as u32, (f64::from(height) * ratio) as u32);
    [(screen_width - w) / 2, (screen_height - h) / 2, w, h]
}

struct Plane {
    handle: plane::Handle,
    properties: Properties,
}

pub struct Output {
    pub card: Card,
    pub connector: connector::Handle,
    pub crtc: crtc::Handle,
    connector_properties: Properties,
    crtc_properties: Properties,
    ui: Plane,
    zpos: u64,
    /// The bottom plane, which mpv puts the video on.
    primary: plane::Handle,
    /// The number of the HDMI port in use, from 1.
    pub hdmi: Option<u32>,
    /// Every plane our CRTC can use, to switch off what the console left.
    planes: Vec<Plane>,
    raw_mode: drm::control::Mode,
    mode: Mode,
    mode_blob: u64,
    modeset: bool,
    pub ui_size: (u32, u32),
    surface: Option<gbm::Surface<()>>,
    framebuffers: HashMap<u32, framebuffer::Handle>,
    shown: Option<gbm::BufferObject<()>>,
    flipping: Option<gbm::BufferObject<()>>,
    pub gbm: gbm::Device<std::os::fd::OwnedFd>,
}

impl Output {
    pub fn open(path: Option<&Path>, ui_size: (u32, u32)) -> Result<Self> {
        let candidates: Vec<PathBuf> = match path {
            Some(path) => vec![path.into()],
            None => (0..8).map(|n| PathBuf::from(format!("/dev/dri/card{n}"))).filter(|p| p.exists()).collect(),
        };
        let (card, connector) = candidates
            .iter()
            .find_map(|path| {
                let card = Card(OpenOptions::new().read(true).write(true).open(path).ok()?);
                let connector = card.connected()?;
                Some((card, connector))
            })
            .ok_or_else(|| error(format!("no connected display on {candidates:?} (is the user in the video group?)")))?;
        card.acquire_master_lock().context("cannot take the display, another program holds it")?;
        card.set_client_capability(drm::ClientCapability::UniversalPlanes, true).context("universal planes")?;
        card.set_client_capability(drm::ClientCapability::Atomic, true).context("atomic modesetting")?;

        let resources = card.resource_handles().context("DRM resources")?;
        let encoders: Vec<_> = connector.encoders().iter().filter_map(|&e| card.get_encoder(e).ok()).collect();
        // Keep the CRTC the console uses, else the first one the encoder accepts.
        let crtc = connector
            .current_encoder()
            .and_then(|e| card.get_encoder(e).ok())
            .and_then(|e| e.crtc())
            .or_else(|| encoders.iter().find_map(|e| resources.filter_crtcs(e.possible_crtcs()).first().copied()))
            .ok_or_else(|| error("no CRTC for the connected display"))?;

        let mut planes = Vec::new();
        let mut ui = None;
        let mut primary = None;
        for handle in card.plane_handles().context("DRM planes")? {
            let info = card.get_plane(handle).context("DRM plane")?;
            if !resources.filter_crtcs(info.possible_crtcs()).contains(&crtc) {
                continue;
            }
            let properties = card.properties(handle)?;
            // The UI takes an overlay whose depth can be set: the video goes on the primary, which is at the bottom.
            let kind = card.property(handle, "type").map(|p| p.0);
            if primary.is_none() && kind == Some(drm::control::PlaneType::Primary as u64) {
                primary = Some(handle);
            }
            if ui.is_none()
                && kind == Some(drm::control::PlaneType::Overlay as u64)
                && info.formats().contains(&(gbm::Format::Argb8888 as u32))
                && let Some((_, drm::control::property::ValueType::UnsignedRange(min, max))) = card.property(handle, "zpos")
                && max > min
            {
                ui = Some((Plane { handle, properties: properties.clone() }, 2.clamp(min, max)));
            }
            planes.push(Plane { handle, properties });
        }
        let (ui, zpos) = ui.ok_or_else(|| error("no overlay plane with ARGB8888 and a settable zpos for the UI"))?;

        let raw_modes = connector.modes();
        let preferred = raw_modes.iter().find(|m| m.mode_type().contains(drm::control::ModeTypeFlags::PREFERRED));
        let raw_mode = *preferred.or_else(|| raw_modes.first()).ok_or_else(|| error("the display offers no mode"))?;
        let ((width, height), (_, _, htotal), (_, _, vtotal)) = (raw_mode.size(), raw_mode.hsync(), raw_mode.vsync());
        let refresh = f64::from(raw_mode.clock()) * 1000.0 / (f64::from(htotal) * f64::from(vtotal));
        let mode = Mode { width: width.into(), height: height.into(), refresh };
        let primary = primary.ok_or_else(|| error("no primary plane"))?;
        let hdmi = (connector.interface() == connector::Interface::HDMIA).then(|| connector.interface_id());

        let gbm = gbm::Device::new(card.as_fd().try_clone_to_owned().context("duplicating the DRM fd")?).context("GBM device")?;
        let surface = gbm
            .create_surface(
                ui_size.0,
                ui_size.1,
                gbm::Format::Argb8888,
                gbm::BufferObjectFlags::SCANOUT | gbm::BufferObjectFlags::RENDERING,
            )
            .context("GBM surface")?;
        Ok(Self {
            connector_properties: card.properties(connector.handle())?,
            crtc_properties: card.properties(crtc)?,
            connector: connector.handle(),
            crtc,
            card,
            ui,
            zpos,
            planes,
            raw_mode,
            mode,
            primary,
            hdmi,
            mode_blob: 0,
            modeset: true,
            ui_size,
            surface: Some(surface),
            framebuffers: HashMap::new(),
            shown: None,
            flipping: None,
            gbm,
        })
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
        let mode = self.mode;
        let [x, y, w, h] = fit(self.ui_size, (mode.width, mode.height));
        let plane = u32::from(self.ui.handle);
        for (name, value) in [
            ("FB_ID", u32::from(framebuffer).into()),
            ("CRTC_ID", u32::from(self.crtc).into()),
            ("SRC_X", 0),
            ("SRC_Y", 0),
            ("SRC_W", u64::from(self.ui_size.0) << 16),
            ("SRC_H", u64::from(self.ui_size.1) << 16),
            ("CRTC_X", x.into()),
            ("CRTC_Y", y.into()),
            ("CRTC_W", w.into()),
            ("CRTC_H", h.into()),
            ("zpos", self.zpos),
        ] {
            request.set(plane, &self.ui.properties, name, value)?;
        }
        if video_off && let Some(video) = self.planes.iter().find(|p| p.handle == self.primary) {
            request.set(video.handle, &video.properties, "FB_ID", 0)?;
            request.set(video.handle, &video.properties, "CRTC_ID", 0)?;
        }
        Ok(Frame { request, buffer })
    }

    /// Asks the display to show a frame at the next vertical blank.
    pub fn commit(&mut self, frame: Frame) -> Result<()> {
        let mut flags = PAGE_FLIP_EVENT | NONBLOCK;
        if self.modeset {
            flags = PAGE_FLIP_EVENT | ALLOW_MODESET;
            self.add_modeset(&frame.request)?;
        }
        let mode = self.mode;
        frame.request.commit(self.fd(), flags).context(&format!("atomic commit at {}x{}@{:.2}", mode.width, mode.height, mode.refresh))?;
        self.modeset = false;
        self.flipping = Some(frame.buffer);
        Ok(())
    }

    fn add_modeset(&mut self, request: &Request) -> Result<()> {
        let blob = self.card.create_property_blob(&self.raw_mode).context("mode blob")?;
        if self.mode_blob != 0 {
            let _ = self.card.destroy_property_blob(self.mode_blob);
        }
        self.mode_blob = blob.into();
        request.set(self.connector, &self.connector_properties, "CRTC_ID", u32::from(self.crtc).into())?;
        request.set(self.crtc, &self.crtc_properties, "MODE_ID", self.mode_blob)?;
        request.set(self.crtc, &self.crtc_properties, "ACTIVE", 1)?;
        for plane in &self.planes {
            let ours = self.card.get_plane(plane.handle).context("DRM plane")?.crtc() == Some(self.crtc);
            if ours && plane.handle != self.ui.handle {
                request.set(plane.handle, &plane.properties, "FB_ID", 0)?;
                request.set(plane.handle, &plane.properties, "CRTC_ID", 0)?;
            }
        }
        Ok(())
    }

    fn framebuffer(&mut self, buffer: &gbm::BufferObject<()>) -> Result<framebuffer::Handle> {
        // SAFETY: a GBM buffer's handle union is read as the u32 GEM handle.
        let key = unsafe { buffer.handle().u32_ };
        if let Some(&framebuffer) = self.framebuffers.get(&key) {
            return Ok(framebuffer);
        }
        let flags = match PlanarBuffer::modifier(buffer) {
            Some(m) if m != drm::buffer::DrmModifier::Invalid => FbCmd2Flags::MODIFIERS,
            _ => FbCmd2Flags::empty(),
        };
        let framebuffer = self.card.add_planar_framebuffer(buffer, flags).context("framebuffer for the UI")?;
        self.framebuffers.insert(key, framebuffer);
        Ok(framebuffer)
    }

    /// Reads the DRM events; true when our flip is done, which frees the previous buffer.
    pub fn flipped(&mut self) -> Result<bool> {
        let flipped = self.card.receive_events().context("DRM events")?.any(|e| matches!(e, Event::PageFlip(_)));
        if flipped {
            self.shown = self.flipping.take();
        }
        Ok(flipped)
    }

    pub fn disable(&mut self) {
        let off = || -> Result<()> {
            let request = Request::new()?;
            for plane in &self.planes {
                if self.card.get_plane(plane.handle).context("DRM plane")?.crtc() == Some(self.crtc) {
                    request.set(plane.handle, &plane.properties, "FB_ID", 0)?;
                    request.set(plane.handle, &plane.properties, "CRTC_ID", 0)?;
                }
            }
            request.commit(self.fd(), 0).context("switching the planes off")
        };
        if let Err(e) = off() {
            eprintln!("screen: {e}");
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.flipping = None;
        self.shown = None;
        self.surface = None;
        for &framebuffer in self.framebuffers.values() {
            let _ = self.card.destroy_framebuffer(framebuffer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn ui_keeps_its_shape_on_any_screen() {
        assert_eq!(fit((1920, 1080), (3840, 2160)), [0, 0, 3840, 2160]);
        assert_eq!(fit((1920, 1080), (3440, 1440)), [440, 0, 2560, 1440]);
        assert_eq!(fit((1920, 1080), (1280, 1024)), [0, 152, 1280, 720]);
    }
}
