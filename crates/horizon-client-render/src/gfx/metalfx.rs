use std::{
    ffi::{CStr, c_char, c_void},
    ptr::{self, NonNull},
    sync::Mutex,
};

#[link(name = "MetalFX", kind = "framework")]
unsafe extern "C" {}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MetalFxKey {
    in_size: [u32; 2],
    out_size: [u32; 2],
    pixel_format: usize,
    device: usize,
}

struct MetalFxScaler(NonNull<c_void>);

// Access to the scaler is serialized by the cache mutex and it is only used from Metal's render path.
unsafe impl Send for MetalFxScaler {}

impl Drop for MetalFxScaler {
    fn drop(&mut self) {
        unsafe { send_void(self.0.as_ptr(), c"release") };
    }
}

enum MetalFxState {
    Ready {
        key: MetalFxKey,
        scaler: MetalFxScaler,
        out_tex: wgpu::Texture,
        _out_view: wgpu::TextureView,
        out_group: wgpu::BindGroup,
    },
    Unsupported(MetalFxKey),
}

impl MetalFxState {
    fn key(&self) -> MetalFxKey {
        match self {
            Self::Ready { key, .. } | Self::Unsupported(key) => *key,
        }
    }
}

pub struct MetalFxCache(Mutex<Option<MetalFxState>>);

impl MetalFxCache {
    pub fn new() -> Self {
        Self(Mutex::new(None))
    }
}

pub fn try_upscale(
    cache: &MetalFxCache,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    in_size: [u32; 2],
    out_size: [u32; 2],
    format: wgpu::TextureFormat,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
) -> Option<wgpu::BindGroup> {
    if in_size[0] >= out_size[0]
        || in_size[1] >= out_size[1]
        || in_size[0] == 0
        || in_size[1] == 0
        || format == wgpu::TextureFormat::Rgba16Float
    {
        return None;
    }

    let src_texture = src_view.texture();
    let input_texture = unsafe { src_texture.as_hal::<wgpu::hal::api::Metal>()? };
    let input = object_ptr(input_texture.raw_handle());
    let pixel_format = unsafe { send_usize(input, c"pixelFormat") };
    let raw_device = unsafe { send_object(input, c"device") };
    let Some(raw_device) = NonNull::new(raw_device) else {
        return None;
    };
    if pixel_format == 0 {
        return None;
    }
    let key = MetalFxKey {
        in_size,
        out_size,
        pixel_format,
        device: raw_device.as_ptr() as usize,
    };

    let mut cached = cache.0.lock().unwrap_or_else(|error| error.into_inner());
    let rebuild = cached.as_ref().is_none_or(|state| state.key() != key);
    if rebuild {
        *cached = None;
        let Some(scaler) = create_scaler(raw_device.as_ptr(), key) else {
            log::debug!("MetalFX spatial scaling is unsupported for this device or format");
            *cached = Some(MetalFxState::Unsupported(key));
            return None;
        };

        let out_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("MetalFX spatial upscale"),
            size: wgpu::Extent3d {
                width: out_size[0],
                height: out_size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let out_view = out_tex.create_view(&Default::default());
        let out_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("MetalFX spatial upscale"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&out_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        *cached = Some(MetalFxState::Ready {
            key,
            scaler,
            out_tex,
            _out_view: out_view,
            out_group,
        });
    }

    let MetalFxState::Ready {
        scaler,
        out_tex,
        out_group,
        ..
    } = cached.as_ref()?
    else {
        return None;
    };
    let output_texture = unsafe { out_tex.as_hal::<wgpu::hal::api::Metal>()? };
    let output = object_ptr(output_texture.raw_handle());
    let encoded = unsafe {
        encoder.as_hal_mut::<wgpu::hal::api::Metal, _, _>(|encoder| {
            let Some(encoder) = encoder else {
                return false;
            };
            let Some(command_buffer) = encoder.raw_command_buffer() else {
                return false;
            };
            let command_buffer = object_ptr(command_buffer);
            unsafe {
                send_void_with_object(scaler.0.as_ptr(), c"setColorTexture:", input);
                send_void_with_object(scaler.0.as_ptr(), c"setOutputTexture:", output);
                send_void_with_usize(
                    scaler.0.as_ptr(),
                    c"setInputContentWidth:",
                    in_size[0] as usize,
                );
                send_void_with_usize(
                    scaler.0.as_ptr(),
                    c"setInputContentHeight:",
                    in_size[1] as usize,
                );
                send_void_with_object(scaler.0.as_ptr(), c"encodeToCommandBuffer:", command_buffer);
            }
            true
        })
    };

    encoded.then(|| out_group.clone())
}

fn create_scaler(device: *mut c_void, key: MetalFxKey) -> Option<MetalFxScaler> {
    let class = unsafe { objc_getClass(c"MTLFXSpatialScalerDescriptor".as_ptr()) };
    if class.is_null() || unsafe { send_bool_with_object(class, c"supportsDevice:", device) == 0 } {
        return None;
    }

    let descriptor = unsafe { send_object(class, c"new") };
    if descriptor.is_null() {
        return None;
    }
    unsafe {
        send_void_with_usize(descriptor, c"setInputWidth:", key.in_size[0] as usize);
        send_void_with_usize(descriptor, c"setInputHeight:", key.in_size[1] as usize);
        send_void_with_usize(descriptor, c"setOutputWidth:", key.out_size[0] as usize);
        send_void_with_usize(descriptor, c"setOutputHeight:", key.out_size[1] as usize);
        send_void_with_usize(descriptor, c"setColorTextureFormat:", key.pixel_format);
        send_void_with_usize(descriptor, c"setOutputTextureFormat:", key.pixel_format);
        send_void_with_usize(descriptor, c"setColorProcessingMode:", 0);
    }
    let scaler =
        unsafe { send_object_with_object(descriptor, c"newSpatialScalerWithDevice:", device) };
    unsafe { send_void(descriptor, c"release") };
    NonNull::new(scaler).map(MetalFxScaler)
}

fn object_ptr<T>(object: &T) -> *mut c_void {
    // objc2::ProtocolObject is repr(C), with its Objective-C object pointer first.
    ptr::from_ref(object).cast_mut().cast()
}

unsafe fn send_object(receiver: *mut c_void, selector: &CStr) -> *mut c_void {
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { send(receiver, sel_registerName(selector.as_ptr())) }
}

unsafe fn send_object_with_object(
    receiver: *mut c_void,
    selector: &CStr,
    argument: *mut c_void,
) -> *mut c_void {
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { send(receiver, sel_registerName(selector.as_ptr()), argument) }
}

unsafe fn send_bool_with_object(
    receiver: *mut c_void,
    selector: &CStr,
    argument: *mut c_void,
) -> i8 {
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { send(receiver, sel_registerName(selector.as_ptr()), argument) }
}

unsafe fn send_usize(receiver: *mut c_void, selector: &CStr) -> usize {
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { send(receiver, sel_registerName(selector.as_ptr())) }
}

unsafe fn send_void(receiver: *mut c_void, selector: &CStr) {
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { send(receiver, sel_registerName(selector.as_ptr())) };
}

unsafe fn send_void_with_object(receiver: *mut c_void, selector: &CStr, argument: *mut c_void) {
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { send(receiver, sel_registerName(selector.as_ptr()), argument) };
}

unsafe fn send_void_with_usize(receiver: *mut c_void, selector: &CStr, argument: usize) {
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { send(receiver, sel_registerName(selector.as_ptr()), argument) };
}
