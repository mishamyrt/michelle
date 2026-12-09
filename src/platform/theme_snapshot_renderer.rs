//! Metal rendering for Michelle's window snapshots.

use std::time::{SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use foreign_types::ForeignType;
use foreign_types::ForeignTypeRef;
use metal::{
    CommandBufferRef, CommandQueue, DeviceRef, LibraryRef, MTLBlendFactor, MTLLoadAction,
    MTLPixelFormat, MTLPrimitiveType, MTLStoreAction, MetalDrawableRef, MetalLayer, MetalLayerRef,
    RenderPassDescriptor, RenderPipelineDescriptor, RenderPipelineState, Texture, TextureRef,
};
use objc2::{
    MainThreadMarker, class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyObject, ProtocolObject},
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGColorSpace, CGImage};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString};
use objc2_quartz_core::{CALayer, CAMetalDrawable, CAMetalLayer};
use smol::channel::Sender;

const SHADERS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/theme_transition.metallib"));

#[link(name = "MetalKit", kind = "framework")]
unsafe extern "C" {
    static MTKTextureLoaderOptionSRGB: &'static NSString;
}

#[derive(Clone)]
pub(super) struct SnapshotLoader(metal::Device);

pub(super) struct WindowSnapshot {
    texture: Texture,
    device: metal::Device,
    pipelines: Pipelines,
    color_space: Option<CFRetained<CGColorSpace>>,
}

const ASH_SPACING: u64 = 12;

struct Pipelines {
    frame: RenderPipelineState,
    ash: RenderPipelineState,
}

#[repr(C)]
struct WindUniforms {
    size: [f32; 2],
    progress: f32,
    seed: u32,
    reverse: u32,
    // Metal rounds the size of the struct up to the alignment of float2.
    padding: u32,
}

pub(super) struct SnapshotRenderer {
    layer: MetalLayer,
    parent: MetalLayer,
    queue: CommandQueue,
    pipelines: Pipelines,
    texture: Texture,
    seed: u32,
    reverse: bool,
    _main_thread: MainThreadMarker,
}

impl SnapshotRenderer {
    pub(super) fn new(
        parent: &CAMetalLayer,
        host: &CALayer,
        snapshot: WindowSnapshot,
        reverse: bool,
        main_thread: MainThreadMarker,
    ) -> Option<Self> {
        let parent_metal = metal_layer(parent);
        let size = parent_metal.drawable_size();
        if snapshot.texture.width() != size.width.ceil() as u64
            || snapshot.texture.height() != size.height.ceil() as u64
        {
            return None;
        }

        let layer = MetalLayer::new();
        layer.set_device(&snapshot.device);
        layer.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
        layer.set_opaque(false);
        layer.set_contents_scale(parent.contentsScale());
        let overlay = appkit_layer(&layer);
        overlay.setFrame(host.bounds());
        overlay.setColorspace(snapshot.color_space.as_deref());
        layer.set_drawable_size(size);

        host.addSublayer(overlay);
        Some(Self {
            layer,
            parent: parent_metal.to_owned(),
            queue: snapshot.device.new_command_queue(),
            pipelines: snapshot.pipelines,
            texture: snapshot.texture,
            seed: transition_seed(),
            reverse,
            _main_thread: main_thread,
        })
    }

    pub(super) fn layer(&self) -> &CAMetalLayer {
        appkit_layer(&self.layer)
    }

    pub(super) fn matches_layer_size(&self) -> bool {
        let size = self.parent.drawable_size();
        self.texture.width() == size.width.ceil() as u64
            && self.texture.height() == size.height.ceil() as u64
    }

    pub(super) fn present(
        &self,
        drawable: &ProtocolObject<dyn CAMetalDrawable>,
        progress: f32,
        presented: Option<Sender<()>>,
    ) {
        // Both bindings refer to the drawable supplied by the display link.
        let drawable =
            unsafe { MetalDrawableRef::from_ptr(std::ptr::from_ref(drawable).cast_mut().cast()) };
        let command = self.queue.new_command_buffer();
        self.composite(command, drawable.texture(), progress);
        if let Some(presented) = presented {
            let handler = RcBlock::new(move |drawable: &AnyObject| {
                let time: f64 = unsafe { msg_send![drawable, presentedTime] };
                if time > 0.0 {
                    let _ = presented.try_send(());
                }
            });
            unsafe {
                let object = &*drawable.as_ptr().cast::<AnyObject>();
                let _: () = msg_send![object, addPresentedHandler: &*handler];
            }
        }
        // The display link expects a direct present after the render commands are committed.
        command.commit();
        drawable.present();
    }

    fn composite(&self, command: &CommandBufferRef, target: &TextureRef, progress: f32) {
        let pass = RenderPassDescriptor::new();
        let color = pass
            .color_attachments()
            .object_at(0)
            .expect("first color attachment");
        color.set_texture(Some(target));
        color.set_load_action(MTLLoadAction::DontCare);
        color.set_store_action(MTLStoreAction::Store);
        let encoder = command.new_render_command_encoder(pass);
        let uniforms = WindUniforms {
            size: [self.texture.width() as f32, self.texture.height() as f32],
            progress,
            seed: self.seed,
            reverse: u32::from(self.reverse),
            padding: 0,
        };
        let bytes = std::ptr::from_ref(&uniforms).cast();
        let len = size_of::<WindUniforms>() as u64;
        encoder.set_render_pipeline_state(&self.pipelines.frame);
        encoder.set_fragment_texture(0, Some(&self.texture));
        encoder.set_fragment_bytes(0, len, bytes);
        encoder.draw_primitives(MTLPrimitiveType::Triangle, 0, 3);
        if progress > 0.0 && progress < 1.0 {
            encoder.set_render_pipeline_state(&self.pipelines.ash);
            encoder.set_vertex_bytes(0, len, bytes);
            let particles = self.texture.width().div_ceil(ASH_SPACING)
                * self.texture.height().div_ceil(ASH_SPACING);
            encoder.draw_primitives_instanced(MTLPrimitiveType::TriangleStrip, 0, 4, particles);
        }
        encoder.end_encoding();
    }
}

impl Drop for SnapshotRenderer {
    fn drop(&mut self) {
        self.layer().removeFromSuperlayer();
    }
}

fn metal_layer(layer: &CAMetalLayer) -> &MetalLayerRef {
    // Both crates bind the same Objective-C class.
    unsafe { MetalLayerRef::from_ptr(std::ptr::from_ref(layer).cast_mut().cast()) }
}

fn appkit_layer(layer: &MetalLayerRef) -> &CAMetalLayer {
    // Both crates bind the same Objective-C class.
    unsafe { &*layer.as_ptr().cast() }
}

impl SnapshotLoader {
    pub(super) fn new(parent: &CAMetalLayer, _: MainThreadMarker) -> Self {
        Self(metal_layer(parent).device().to_owned())
    }

    /// Upload the captured image and compile the pipelines on the capture callback queue.
    pub(super) fn load(&self, image: &CGImage) -> Option<WindowSnapshot> {
        let device = &self.0;
        let texture = unsafe {
            // The loader and its return value use the same Metal objects as metal-rs.
            let loader: Allocated<AnyObject> = msg_send![class!(MTKTextureLoader), alloc];
            let device_obj = &*device.as_ptr().cast::<AnyObject>();
            let loader: Retained<AnyObject> = msg_send![loader, initWithDevice: device_obj];
            let value = NSNumber::numberWithBool(false);
            let options = NSDictionary::from_slices(&[MTKTextureLoaderOptionSRGB], &[&*value]);
            let texture: Result<Retained<AnyObject>, Retained<NSError>> =
                msg_send![&loader, newTextureWithCGImage: image, options: &*options, error: _];
            Texture::from_ptr(Retained::into_raw(texture.ok()?).cast())
        };
        let library = device.new_library_with_data(SHADERS).ok()?;
        Some(WindowSnapshot {
            texture,
            device: device.clone(),
            pipelines: Pipelines::new(device, &library),
            color_space: CGImage::color_space(Some(image)),
        })
    }
}

fn transition_seed() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos()
}

impl Pipelines {
    fn new(device: &DeviceRef, library: &LibraryRef) -> Self {
        Self {
            frame: pipeline(device, library, "theme_transition", false),
            ash: pipeline(device, library, "theme_ash", true),
        }
    }
}

fn pipeline(
    device: &DeviceRef,
    library: &LibraryRef,
    name: &str,
    blend: bool,
) -> RenderPipelineState {
    let vertex = library
        .get_function(&format!("{name}_vertex"), None)
        .expect("theme transition vertex shader");
    let fragment = library
        .get_function(&format!("{name}_fragment"), None)
        .expect("theme transition fragment shader");
    let descriptor = RenderPipelineDescriptor::new();
    descriptor.set_label(name);
    descriptor.set_vertex_function(Some(&vertex));
    descriptor.set_fragment_function(Some(&fragment));
    let color = descriptor
        .color_attachments()
        .object_at(0)
        .expect("first color attachment");
    color.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
    if blend {
        color.set_blending_enabled(true);
        color.set_source_rgb_blend_factor(MTLBlendFactor::One);
        color.set_source_alpha_blend_factor(MTLBlendFactor::One);
        color.set_destination_rgb_blend_factor(MTLBlendFactor::OneMinusSourceAlpha);
        color.set_destination_alpha_blend_factor(MTLBlendFactor::OneMinusSourceAlpha);
    }
    device
        .new_render_pipeline_state(&descriptor)
        .expect("theme transition pipeline")
}
