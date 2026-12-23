//! dmabuf frame copier.
//!
//! CEF only lends us its dmabuf for the duration of OnAcceleratedPaint (the
//! buffer goes back to CEF's pool when the callback returns). So each frame is
//! imported through EGL and blitted on the GPU into one of a few buffers we
//! own. Those are exported as dmabufs (EGL_MESA_image_dma_buf_export) and
//! handed to GTK as GdkDmabufTextures, which GtkGraphicsOffload can put on a
//! Wayland subsurface without another copy.

use std::ffi::c_void;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use glow::HasContext;
use gtk::gdk;
use gtk::prelude::*;
use khronos_egl as egl;

type Egl = egl::DynamicInstance<egl::EGL1_5>;

// EGL_EXT_image_dma_buf_import(_modifiers)
const LINUX_DMA_BUF_EXT: egl::Enum = 0x3270;
const LINUX_DRM_FOURCC_EXT: usize = 0x3271;
const PLANE_FD: [usize; 4] = [0x3272, 0x3275, 0x3278, 0x3440];
const PLANE_OFFSET: [usize; 4] = [0x3273, 0x3276, 0x3279, 0x3441];
const PLANE_PITCH: [usize; 4] = [0x3274, 0x3277, 0x327A, 0x3442];
const PLANE_MOD_LO: [usize; 4] = [0x3443, 0x3445, 0x3447, 0x3449];
const PLANE_MOD_HI: [usize; 4] = [0x3444, 0x3446, 0x3448, 0x344A];
const GL_TEXTURE_2D_KHR: egl::Enum = 0x30B1;
const EGL_WIDTH: usize = 0x3057;
const EGL_HEIGHT: usize = 0x3056;
const EGL_NONE: usize = 0x3038;

pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;

pub const fn fourcc(code: &[u8; 4]) -> u32 {
    (code[0] as u32) | (code[1] as u32) << 8 | (code[2] as u32) << 16 | (code[3] as u32) << 24
}
/// BGRA in memory (CEF_COLOR_TYPE_BGRA_8888).
pub const DRM_FORMAT_ARGB8888: u32 = fourcc(b"AR24");
/// RGBA in memory (CEF_COLOR_TYPE_RGBA_8888).
pub const DRM_FORMAT_ABGR8888: u32 = fourcc(b"AB24");

type ImageTargetTexture2DOes = unsafe extern "system" fn(target: u32, image: *const c_void);
type ExportQueryMesa = unsafe extern "system" fn(
    dpy: *mut c_void,
    image: *mut c_void,
    fourcc: *mut i32,
    num_planes: *mut i32,
    modifiers: *mut u64,
) -> u32;
type ExportMesa = unsafe extern "system" fn(
    dpy: *mut c_void,
    image: *mut c_void,
    fds: *mut i32,
    strides: *mut i32,
    offsets: *mut i32,
) -> u32;

/// One incoming dmabuf plane (fd borrowed for the call).
#[derive(Clone, Copy, Debug)]
pub struct InPlane {
    pub fd: i32,
    pub stride: u32,
    pub offset: u64,
}

/// A frame lent to us by the producer for the duration of one call.
#[derive(Debug)]
pub struct InFrame<'a> {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: &'a [InPlane],
}

struct Target {
    width: u32,
    height: u32,
    tex: glow::Texture,
    image: egl::Image,
    fds: Vec<OwnedFd>,
    strides: Vec<u32>,
    offsets: Vec<u32>,
    fourcc: u32,
    modifier: u64,
    /// True while GTK holds a texture made from this buffer.
    busy: Arc<AtomicBool>,
}

/// Most buffers alive per surface; with more in flight frames are dropped.
pub const MAX_TARGETS: usize = 6;

pub struct Blitter {
    egl: Egl,
    dpy: egl::Display,
    ctx: gdk::GLContext,
    gl: glow::Context,
    image_target: ImageTargetTexture2DOes,
    export_query: ExportQueryMesa,
    export: ExportMesa,
    read_fbo: glow::Framebuffer,
    draw_fbo: glow::Framebuffer,
    targets: Vec<Target>,
    finish: bool,
    pub renderer: String,
}

impl Blitter {
    pub fn new(display: &gdk::Display) -> Result<Self, String> {
        let ctx = display.create_gl_context().map_err(|e| format!("create_gl_context: {e}"))?;
        ctx.set_allowed_apis(gdk::GLAPI::GLES);
        ctx.realize().map_err(|e| format!("GL realize: {e}"))?;
        ctx.make_current();

        // SAFETY: loads libEGL.so.1; GTK itself already uses it.
        let egl = unsafe { Egl::load_required() }.map_err(|e| format!("load libEGL: {e}"))?;
        let dpy = egl.get_current_display().ok_or("GTK is not using EGL")?;
        let extensions = egl
            .query_string(Some(dpy), egl::EXTENSIONS)
            // coverage: off, only a broken driver fails here
            .map_err(|e| format!("eglQueryString: {e}"))?
            // coverage: on
            .to_string_lossy()
            .into_owned();
        for needed in ["EGL_EXT_image_dma_buf_import", "EGL_MESA_image_dma_buf_export", "EGL_KHR_gl_texture_2D_image"] {
            if !extensions.split(' ').any(|e| e == needed) {
                return Err(format!("missing {needed}"));
            }
        }

        let proc = |name: &str| egl.get_proc_address(name).map(|f| f as *const c_void);
        let image_target = proc("glEGLImageTargetTexture2DOES").ok_or("no glEGLImageTargetTexture2DOES")?;
        let export_query = proc("eglExportDMABUFImageQueryMESA").ok_or("no eglExportDMABUFImageQueryMESA")?;
        let export = proc("eglExportDMABUFImageMESA").ok_or("no eglExportDMABUFImageMESA")?;

        // SAFETY: function pointers come from eglGetProcAddress for the current context.
        let gl = unsafe { glow::Context::from_loader_function(|name| proc(name).unwrap_or(std::ptr::null())) };
        let renderer = unsafe { gl.get_parameter_string(glow::RENDERER) };
        let (read_fbo, draw_fbo) = unsafe { (gl.create_framebuffer()?, gl.create_framebuffer()?) };

        Ok(Self {
            // SAFETY: signatures match the extension specs.
            image_target: unsafe { std::mem::transmute::<*const c_void, ImageTargetTexture2DOes>(image_target) },
            export_query: unsafe { std::mem::transmute::<*const c_void, ExportQueryMesa>(export_query) },
            export: unsafe { std::mem::transmute::<*const c_void, ExportMesa>(export) },
            egl,
            dpy,
            ctx,
            gl,
            read_fbo,
            draw_fbo,
            targets: Vec::new(),
            finish: std::env::var("SURF_SYNC").map_or(true, |v| v != "flush"),
            renderer,
        })
    }

    /// Copies `frame` into a buffer we own and wraps it as a GdkTexture.
    /// Returns None when all our buffers are still on screen (frame dropped).
    /// With `check`, also whether the frame came out empty: a row across
    /// its middle with nothing in it, not even alpha (pages are opaque, so
    /// that is a buffer the GPU process never drew into).
    pub fn copy(
        &mut self,
        display: &gdk::Display,
        frame: &InFrame,
        check: bool,
    ) -> Result<Option<(gdk::Texture, usize, bool)>, String> {
        self.ctx.make_current();
        self.collect(frame.width, frame.height);
        let Some(index) = self.free_target(frame.width, frame.height)? else {
            return Ok(None);
        };

        let src_image = self.import(frame)?;
        let gl = &self.gl;
        let target = &self.targets[index];
        // SAFETY: plain GL calls on our current context.
        let result = unsafe {
            let src_tex = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(src_tex));
            (self.image_target)(glow::TEXTURE_2D, src_image.as_ptr());
            gl.bind_texture(glow::TEXTURE_2D, None);

            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.read_fbo));
            gl.framebuffer_texture_2d(
                glow::READ_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(src_tex),
                0,
            );
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.draw_fbo));
            gl.framebuffer_texture_2d(
                glow::DRAW_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(target.tex),
                0,
            );
            let status = gl.check_framebuffer_status(glow::READ_FRAMEBUFFER);
            let result = if status != glow::FRAMEBUFFER_COMPLETE {
                // coverage: off, only a broken driver fails here
                Err(format!("source framebuffer incomplete: {status:#x}"))
                // coverage: on
            } else {
                let (w, h) = (frame.width as i32, frame.height as i32);
                gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
                // The producer reuses its buffer after we return, and GTK has
                // no fence input for dmabuf textures: finish the copy here.
                if self.finish {
                    gl.finish()
                } else {
                    gl.flush()
                }
                match gl.get_error() {
                    glow::NO_ERROR if check => {
                        let width = w.clamp(1, 512);
                        let mut row = vec![0u8; width as usize * 4];
                        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.draw_fbo));
                        gl.read_pixels(
                            0,
                            h / 2,
                            width,
                            1,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelPackData::Slice(Some(&mut row)),
                        );
                        Ok(row.iter().all(|b| *b == 0))
                    }
                    glow::NO_ERROR => Ok(false),
                    // coverage: off, only a broken driver fails here
                    e => Err(format!("GL error {e:#x}")),
                    // coverage: on
                }
            };
            gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, None, 0);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            gl.delete_texture(src_tex);
            result
        };
        let _ = self.egl.destroy_image(self.dpy, src_image);
        let empty = result?;
        self.wrap(display, index).map(|t| Some((t, index, empty)))
    }

    fn import(&self, frame: &InFrame) -> Result<egl::Image, String> {
        let mut attribs = vec![
            EGL_WIDTH,
            frame.width as usize,
            EGL_HEIGHT,
            frame.height as usize,
            LINUX_DRM_FOURCC_EXT,
            frame.fourcc as usize,
        ];
        for (i, plane) in frame.planes.iter().enumerate().take(4) {
            attribs.extend_from_slice(&[
                PLANE_FD[i],
                plane.fd as usize,
                PLANE_OFFSET[i],
                plane.offset as usize,
                PLANE_PITCH[i],
                plane.stride as usize,
            ]);
            if frame.modifier != DRM_FORMAT_MOD_INVALID {
                attribs.extend_from_slice(&[
                    PLANE_MOD_LO[i],
                    (frame.modifier & 0xffff_ffff) as usize,
                    PLANE_MOD_HI[i],
                    (frame.modifier >> 32) as usize,
                ]);
            }
        }
        attribs.push(EGL_NONE);
        // SAFETY: EGL_NO_CONTEXT + null buffer is what the dmabuf import spec requires.
        unsafe {
            self.egl.create_image(
                self.dpy,
                egl::Context::from_ptr(egl::NO_CONTEXT),
                LINUX_DMA_BUF_EXT,
                egl::ClientBuffer::from_ptr(std::ptr::null_mut()),
                &attribs,
            )
        }
        .map_err(|e| {
            format!(
                "dmabuf import ({}x{}, fourcc {:#x}, modifier {:#x}): {e}",
                frame.width, frame.height, frame.fourcc, frame.modifier
            )
        })
    }

    /// Frees buffers of another size that GTK no longer uses.
    fn collect(&mut self, width: u32, height: u32) {
        let mut i = 0;
        while i < self.targets.len() {
            let t = &self.targets[i];
            if (t.width != width || t.height != height) && !t.busy.load(Ordering::Acquire) {
                let t = self.targets.swap_remove(i);
                self.destroy(t);
            } else {
                i += 1;
            }
        }
    }

    fn free_target(&mut self, width: u32, height: u32) -> Result<Option<usize>, String> {
        if let Some(i) =
            self.targets.iter().position(|t| t.width == width && t.height == height && !t.busy.load(Ordering::Acquire))
        {
            return Ok(Some(i));
        }
        if self.targets.len() >= MAX_TARGETS {
            return Ok(None);
        }
        let target = self.allocate(width, height)?;
        self.targets.push(target);
        Ok(Some(self.targets.len() - 1))
    }

    fn allocate(&self, width: u32, height: u32) -> Result<Target, String> {
        let gl = &self.gl;
        // SAFETY: GL/EGL calls on our current context; out-pointers sized for 4 planes.
        unsafe {
            let tex = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, width as i32, height as i32);
            gl.bind_texture(glow::TEXTURE_2D, None);

            let egl_ctx = self.egl.get_current_context().ok_or("no current EGL context")?;
            let image = self
                .egl
                .create_image(
                    self.dpy,
                    egl_ctx,
                    GL_TEXTURE_2D_KHR,
                    egl::ClientBuffer::from_ptr(tex.0.get() as usize as *mut c_void),
                    &[EGL_NONE],
                )
                // coverage: off, only a broken driver fails here
                .map_err(|e| format!("eglCreateImage(GL texture): {e}"))?;
            // coverage: on

            let (mut fourcc, mut n_planes, mut modifiers) = (0i32, 0i32, [0u64; 4]);
            if (self.export_query)(
                self.dpy.as_ptr(),
                image.as_ptr(),
                &mut fourcc,
                &mut n_planes,
                modifiers.as_mut_ptr(),
            ) == 0
            {
                // coverage: off, only a broken driver fails here
                return Err("eglExportDMABUFImageQueryMESA failed".into());
                // coverage: on
            }
            let n = n_planes.clamp(1, 4) as usize;
            let (mut fds, mut strides, mut offsets) = ([-1i32; 4], [0i32; 4], [0i32; 4]);
            if (self.export)(
                self.dpy.as_ptr(),
                image.as_ptr(),
                fds.as_mut_ptr(),
                strides.as_mut_ptr(),
                offsets.as_mut_ptr(),
            ) == 0
            {
                // coverage: off, only a broken driver fails here
                return Err("eglExportDMABUFImageMESA failed".into());
                // coverage: on
            }
            // The exported fds are ours to close. Planes may repeat one fd:
            // dup repeats so each OwnedFd closes exactly once.
            let mut owned = Vec::with_capacity(n);
            for i in 0..n {
                let fd = fds[i];
                if fd < 0 {
                    // coverage: off, only a broken driver fails here
                    return Err(format!("exported plane {i} has no fd"));
                    // coverage: on
                }
                let fd = if fds[..i].contains(&fd) { libc::dup(fd) } else { fd };
                owned.push(OwnedFd::from_raw_fd(fd));
            }
            let fds = owned;
            Ok(Target {
                width,
                height,
                tex,
                image,
                fds,
                strides: strides[..n].iter().map(|&s| s as u32).collect(),
                offsets: offsets[..n].iter().map(|&o| o as u32).collect(),
                fourcc: fourcc as u32,
                modifier: modifiers[0],
                busy: Arc::new(AtomicBool::new(false)),
            })
        }
    }

    fn wrap(&self, display: &gdk::Display, index: usize) -> Result<gdk::Texture, String> {
        let t = &self.targets[index];
        let mut builder = gdk::DmabufTextureBuilder::new()
            .set_display(display)
            .set_width(t.width)
            .set_height(t.height)
            .set_fourcc(t.fourcc)
            .set_modifier(t.modifier)
            .set_premultiplied(true)
            .set_n_planes(t.fds.len() as u32);
        for (i, fd) in t.fds.iter().enumerate() {
            // SAFETY: the fds stay open while the texture uses them (below).
            builder = unsafe { builder.set_fd(i as u32, fd.as_raw_fd()) }
                .set_stride(i as u32, t.strides[i])
                .set_offset(i as u32, t.offsets[i]);
        }
        t.busy.store(true, Ordering::Release);
        let busy = t.busy.clone();
        // SAFETY: the fds stay open until `busy` is cleared by the release func.
        unsafe { builder.build_with_release_func(move || busy.store(false, Ordering::Release)) }.map_err(|e| {
            // coverage: off, only a broken driver fails here
            t.busy.store(false, Ordering::Release);
            format!("GdkDmabufTexture: {e}")
            // coverage: on
        })
    }

    fn destroy(&self, t: Target) {
        // SAFETY: our context is current (callers made it so).
        unsafe { self.gl.delete_texture(t.tex) };
        let _ = self.egl.destroy_image(self.dpy, t.image);
        drop(t.fds);
    }

    /// Test helper: reads back one of our buffers as RGBA.
    pub fn read_back(&self, texture_index: usize) -> Vec<u8> {
        self.ctx.make_current();
        let t = &self.targets[texture_index];
        let mut out = vec![0u8; (t.width * t.height * 4) as usize];
        // SAFETY: out is sized for width*height RGBA.
        unsafe {
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.read_fbo));
            self.gl.framebuffer_texture_2d(
                glow::READ_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(t.tex),
                0,
            );
            self.gl.read_pixels(
                0,
                0,
                t.width as i32,
                t.height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut out)),
            );
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        }
        out
    }

    pub fn target_info(&self, index: usize) -> (u32, u64, usize) {
        let t = &self.targets[index];
        (t.fourcc, t.modifier, t.fds.len())
    }
}

impl Drop for Blitter {
    fn drop(&mut self) {
        self.ctx.make_current();
        for t in std::mem::take(&mut self.targets) {
            self.destroy(t);
        }
        // SAFETY: our context is current.
        unsafe {
            self.gl.delete_framebuffer(self.read_fbo);
            self.gl.delete_framebuffer(self.draw_fbo);
        }
    }
}

/// The render node (/dev/dri/renderD…) GTK draws on, asked from GTK's EGL
/// display; None with a single render node, where there is nothing to pick.
///
/// Chromium picks the node the compositor names as its main device. With two
/// GPUs that can be another one than its GL draws on: frame buffers made
/// there cannot be drawn into, and pages never show (black).
pub fn gtk_render_node(display: &gdk::Display) -> Option<String> {
    let nodes = std::fs::read_dir("/dev/dri").ok()?;
    if nodes.filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().starts_with("renderD")).count() < 2 {
        return None;
    }
    draws_on(display)
}

pub(crate) fn draws_on(display: &gdk::Display) -> Option<String> {
    let ctx = display.create_gl_context().ok()?;
    ctx.set_allowed_apis(gdk::GLAPI::GLES);
    ctx.realize().ok()?;
    ctx.make_current();
    let node = current_render_node();
    gdk::GLContext::clear_current();
    node
}

fn current_render_node() -> Option<String> {
    const EGL_DEVICE_EXT: i32 = 0x322C;
    const EGL_DRM_RENDER_NODE_FILE_EXT: i32 = 0x3377;
    type QueryDisplayAttrib = unsafe extern "system" fn(*mut c_void, i32, *mut isize) -> u32;
    type QueryDeviceString = unsafe extern "system" fn(*mut c_void, i32) -> *const std::ffi::c_char;
    // SAFETY: loads libEGL.so.1; GTK itself already uses it.
    let egl = unsafe { Egl::load_required() }.ok()?;
    let dpy = egl.get_current_display()?;
    let query_display = egl.get_proc_address("eglQueryDisplayAttribEXT")?;
    let query_device = egl.get_proc_address("eglQueryDeviceStringEXT")?;
    // SAFETY: EGL_EXT_device_query entry points, called as specified; the
    // string belongs to EGL and is copied at once.
    unsafe {
        let query_display: QueryDisplayAttrib = std::mem::transmute(query_display);
        let query_device: QueryDeviceString = std::mem::transmute(query_device);
        let mut device = 0isize;
        if query_display(dpy.as_ptr(), EGL_DEVICE_EXT, &mut device) == 0 || device == 0 {
            return None;
        }
        let name = query_device(device as *mut c_void, EGL_DRM_RENDER_NODE_FILE_EXT);
        (!name.is_null()).then(|| std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned())
    }
}
