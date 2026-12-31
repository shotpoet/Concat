// SPDX-License-Identifier: AGPL-3.0-or-later

//! 宿主提供事件循环，界面和监视器共用同一个图形设备

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;

use i_slint_core::cursor::{MouseCursorHandling, MouseCursorInner};
use i_slint_core::window::{InputMethodRequest, WindowAdapterInternal};
use slint::platform::skia_renderer::SkiaWGPU30Renderer;
use slint::platform::software_renderer::SoftwareRenderer;
use slint::platform::{Clipboard, EventLoopProxy, Platform, Renderer, WindowAdapter};
use slint::{EventLoopError, PhysicalSize, PlatformError, Window};

use super::{Cursor, Frame, InputMethod};
use crate::gpu::Gpu;

type Job = Box<dyn FnOnce() + Send>;

struct Proxy(mpsc::Sender<Job>);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        self.invoke_from_event_loop(Box::new(super::request_close))
    }

    fn invoke_from_event_loop(&self, event: Job) -> Result<(), EventLoopError> {
        self.0
            .send(event)
            .map_err(|_| EventLoopError::EventLoopTerminated)
    }
}

pub(super) struct Backend(pub Rc<Surface>);

impl Platform for Backend {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy(self.0.tx.clone())))
    }

    fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
        if clipboard == Clipboard::DefaultClipboard {
            *self.0.clipboard.borrow_mut() = Some(text.to_owned());
            self.0.copied.set(true);
        }
    }

    fn clipboard_text(&self, _: Clipboard) -> Option<String> {
        self.0.clipboard.borrow().clone()
    }
}

pub(super) struct Surface {
    pub window: Window,
    pub size: Cell<PhysicalSize>,
    pub dirty: Cell<bool>,
    pub input: RefCell<Option<InputMethod>>,
    pub cursor: Cell<Cursor>,
    pub clipboard: RefCell<Option<String>>,
    pub copied: Cell<bool>,
    pub jobs: mpsc::Receiver<Job>,
    tx: mpsc::Sender<Job>,
    canvas: Canvas,
}

impl Surface {
    pub fn new() -> (Rc<Surface>, Option<Gpu>) {
        let gpu = Gpu::acquire().and_then(|gpu| {
            match SkiaWGPU30Renderer::new(
                gpu.instance.clone(),
                gpu.adapter.clone(),
                gpu.device.clone(),
                gpu.queue.clone(),
            ) {
                Ok(renderer) => Some((gpu, renderer)),
                Err(error) => {
                    log::warn!("Skia: {error}");
                    None
                }
            }
        });
        let (canvas, gpu) = match gpu {
            Some((gpu, renderer)) => (
                Canvas::Gpu(Box::new(GpuCanvas {
                    renderer,
                    gpu: gpu.clone(),
                    target: RefCell::default(),
                })),
                Some(gpu),
            ),
            None => (Canvas::Software(Box::new(SoftwareRenderer::new())), None),
        };
        let (tx, jobs) = mpsc::channel();
        let surface = Rc::new_cyclic(|weak| Surface {
            window: Window::new(weak.clone() as std::rc::Weak<dyn WindowAdapter>),
            size: Cell::new(PhysicalSize::new(1, 1)),
            dirty: Cell::new(true),
            input: RefCell::default(),
            cursor: Cell::new(Cursor::Default),
            clipboard: RefCell::default(),
            copied: Cell::new(false),
            tx,
            jobs,
            canvas,
        });
        (surface, gpu)
    }

    pub fn pending(&self) -> bool {
        matches!(&self.canvas, Canvas::Gpu(canvas) if canvas.target.borrow().as_ref().is_some_and(|t| t.pending.is_some() || t.dirty))
    }

    pub fn recycle(&self) {
        if let Canvas::Gpu(canvas) = &self.canvas {
            canvas.target.borrow_mut().take();
        }
        self.clipboard.borrow_mut().take();
        self.input.borrow_mut().take();
        self.cursor.set(Cursor::Default);
        self.copied.set(false);
    }

    pub fn draw(&self) -> Result<Option<Frame>, String> {
        let size = self.size.get();
        let dirty = self.dirty.replace(false) || self.window.has_active_animations();
        match &self.canvas {
            Canvas::Gpu(canvas) => canvas.draw(size, dirty),
            Canvas::Software(renderer) if dirty => {
                let mut rgb =
                    vec![slint::Rgb8Pixel::default(); size.width as usize * size.height as usize];
                renderer.render(&mut rgb, size.width as usize);
                let bytes = rgb.into_iter().flat_map(|p| [p.b, p.g, p.r, 255]).collect();
                Ok(Some(Frame {
                    width: size.width,
                    height: size.height,
                    bytes,
                }))
            }
            _ => Ok(None),
        }
    }
}

impl WindowAdapter for Surface {
    fn window(&self) -> &Window {
        &self.window
    }
    fn size(&self) -> PhysicalSize {
        self.size.get()
    }
    fn request_redraw(&self) {
        self.dirty.set(true);
    }
    fn renderer(&self) -> &dyn Renderer {
        match &self.canvas {
            Canvas::Gpu(canvas) => &canvas.renderer,
            Canvas::Software(renderer) => renderer.as_ref(),
        }
    }
    fn internal(&self, _: i_slint_core::InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }
}

impl WindowAdapterInternal for Surface {
    fn input_method_request(&self, request: InputMethodRequest) {
        *self.input.borrow_mut() = match request {
            InputMethodRequest::Enable(properties) | InputMethodRequest::Update(properties) => {
                Some(properties)
            }
            _ => None,
        };
    }

    fn set_mouse_cursor(&self, cursor: MouseCursorInner) -> MouseCursorHandling {
        self.cursor.set(match cursor {
            MouseCursorInner::BuiltIn(kind) => kind,
            _ => Cursor::Default,
        });
        MouseCursorHandling::Platform
    }
}

enum Canvas {
    Gpu(Box<GpuCanvas>),
    Software(Box<SoftwareRenderer>),
}

struct GpuCanvas {
    renderer: SkiaWGPU30Renderer,
    gpu: Gpu,
    target: RefCell<Option<Target>>,
}

struct Target {
    texture: wgpu::Texture,
    buffer: wgpu::Buffer,
    stride: u32,
    pending: Option<mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
    dirty: bool,
}

impl Target {
    fn new(gpu: &Gpu, size: PhysicalSize) -> Self {
        let device = &gpu.device;
        let stride = (size.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("editor"),
            size: wgpu::Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: if cfg!(windows) {
                wgpu::TextureFormat::Rgba8Unorm
            } else {
                wgpu::TextureFormat::Bgra8Unorm
            },
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        // 在 Skia 接管前由 wgpu 初始化纹理，首次回读时保留已绘制的内容
        let mut encoder = device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("editor texture initialization"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &texture.create_view(&Default::default()),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        gpu.queue.submit([encoder.finish()]);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("editor readback"),
            size: u64::from(stride) * u64::from(size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self {
            texture,
            buffer,
            stride,
            pending: None,
            dirty: true,
        }
    }

    fn pixels(&self, size: PhysicalSize) -> Result<Frame, String> {
        let data = self
            .buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|e| e.to_string())?;
        let width = size.width as usize * 4;
        let mut bytes = Vec::with_capacity(width * size.height as usize);
        for row in data.chunks_exact(self.stride as usize) {
            bytes.extend_from_slice(&row[..width]);
        }
        drop(data);
        self.buffer.unmap();
        if cfg!(windows) {
            for pixel in bytes.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
        }
        Ok(Frame {
            width: size.width,
            height: size.height,
            bytes,
        })
    }
}

impl GpuCanvas {
    // 只允许一个未完成的回读，绘制过程中产生的更新合并到下一帧
    fn draw(&self, size: PhysicalSize, dirty: bool) -> Result<Option<Frame>, String> {
        if self.gpu.lost.load(Ordering::Relaxed) {
            return Err("GPU device lost".into());
        }
        let device = &self.gpu.device;
        let mut slot = self.target.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|t| (t.texture.width(), t.texture.height()) != (size.width, size.height))
        {
            *slot = None;
        }
        let target = slot.get_or_insert_with(|| Target::new(&self.gpu, size));
        target.dirty |= dirty;
        let mut frame = None;
        if let Some(rx) = &target.pending {
            device
                .poll(wgpu::PollType::Poll)
                .map_err(|e| e.to_string())?;
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return Ok(None),
                Err(error) => return Err(error.to_string()),
                Ok(result) => result.map_err(|e| e.to_string())?,
            }
            target.pending = None;
            frame = Some(target.pixels(size)?);
        }
        if target.dirty {
            target.dirty = false;
            self.renderer
                .render_to_texture(&target.texture)
                .map_err(|e| e.to_string())?;
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                target.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &target.buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(target.stride),
                        rows_per_image: None,
                    },
                },
                target.texture.size(),
            );
            self.gpu.queue.submit([encoder.finish()]);
            let (tx, rx) = mpsc::channel();
            target
                .buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = tx.send(result);
                });
            target.pending = Some(rx);
        }
        Ok(frame)
    }
}
