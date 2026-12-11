use std::ffi::{c_char, c_void};
use std::ptr;
use std::sync::Mutex;

#[link(name = "MetalFX", kind = "framework")]
unsafe extern "C" {}

#[link(name = "objc", kind = "framework")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
}

pub struct MetalFxState {
    scaler: *mut c_void,
    in_size: [u32; 2],
    out_size: [u32; 2],
    pixel_format: usize,
    _out_tex: wgpu::Texture,
    _out_view: wgpu::TextureView,
    out_group: wgpu::BindGroup,
}

unsafe impl Send for MetalFxState {}

impl Drop for MetalFxState {
    fn drop(&mut self) {
        if !self.scaler.is_null() {
            unsafe {
                let msg_void: unsafe extern "C" fn(*mut c_void, *mut c_void) = std::mem::transmute(objc_msgSend as *const ());
                msg_void(self.scaler, sel_registerName(c"release".as_ptr()));
            }
        }
    }
}

pub struct MetalFxCache(pub Mutex<Option<MetalFxState>>);

impl MetalFxCache {
    pub fn new() -> Self { Self(Mutex::new(None)) }
}

pub fn try_upscale(cache: &MetalFxCache, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, src_view: &wgpu::TextureView, in_size: [u32; 2], out_size: [u32; 2], format: wgpu::TextureFormat, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler) -> Option<wgpu::BindGroup> {
    if in_size[0] >= out_size[0] || in_size[1] >= out_size[1] || in_size[0] == 0 || in_size[1] == 0 { return None; }
    let src_tex = src_view.texture();
    let raw_in_ptr: *mut c_void = unsafe {
        match src_tex.as_hal::<wgpu::hal::api::Metal>() {
            Some(t) => std::mem::transmute_copy(&t.raw_texture()),
            None => ptr::null_mut(),
        }
    };
    if raw_in_ptr.is_null() { return None; }
    let (pixel_format, raw_device) = unsafe {
        let mu: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize = std::mem::transmute(objc_msgSend as *const ());
        let mp: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
        (mu(raw_in_ptr, sel_registerName(c"pixelFormat".as_ptr())), mp(raw_in_ptr, sel_registerName(c"device".as_ptr())))
    };
    if raw_device.is_null() || pixel_format == 0 { return None; }
    let mut guard = cache.0.lock().ok()?;
    let rebuild = match guard.as_ref() { Some(s) => s.in_size != in_size || s.out_size != out_size || s.pixel_format != pixel_format, None => true };
    if rebuild {
        *guard = None;
        let scaler = unsafe {
            let cls = objc_getClass(c"MTLFXSpatialScalerDescriptor".as_ptr());
            if cls.is_null() { return None; }
            let mb: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> bool = std::mem::transmute(objc_msgSend as *const ());
            if !mb(cls, sel_registerName(c"supportsDevice:".as_ptr()), raw_device) { return None; }
            let mp: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
            let desc = mp(cls, sel_registerName(c"new".as_ptr()));
            if desc.is_null() { return None; }
            let msu: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) = std::mem::transmute(objc_msgSend as *const ());
            msu(desc, sel_registerName(c"setInputWidth:".as_ptr()), in_size[0] as usize);
            msu(desc, sel_registerName(c"setInputHeight:".as_ptr()), in_size[1] as usize);
            msu(desc, sel_registerName(c"setOutputWidth:".as_ptr()), out_size[0] as usize);
            msu(desc, sel_registerName(c"setOutputHeight:".as_ptr()), out_size[1] as usize);
            msu(desc, sel_registerName(c"setColorTextureFormat:".as_ptr()), pixel_format);
            msu(desc, sel_registerName(c"setOutputTextureFormat:".as_ptr()), pixel_format);
            msu(desc, sel_registerName(c"setColorProcessingMode:".as_ptr()), 0);
            let mm: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
            let sc = mm(desc, sel_registerName(c"newSpatialScalerWithDevice:".as_ptr()), raw_device);
            let mv: unsafe extern "C" fn(*mut c_void, *mut c_void) = std::mem::transmute(objc_msgSend as *const ());
            mv(desc, sel_registerName(c"release".as_ptr()));
            if sc.is_null() { return None; }
            sc
        };
        let out_tex = device.create_texture(&wgpu::TextureDescriptor { label: Some("MetalFX Out"), size: wgpu::Extent3d { width: out_size[0], height: out_size[1], depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format, usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[] });
        let out_view = out_tex.create_view(&Default::default());
        let out_group = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("MetalFX BG"), layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&out_view) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) }] });
        *guard = Some(MetalFxState { scaler, in_size, out_size, pixel_format, _out_tex: out_tex, _out_view: out_view, out_group });
    }
    let state = guard.as_ref()?;
    let raw_out_ptr: *mut c_void = unsafe {
        match state._out_tex.as_hal::<wgpu::hal::api::Metal>() {
            Some(t) => std::mem::transmute_copy(&t.raw_texture()),
            None => ptr::null_mut(),
        }
    };
    if raw_out_ptr.is_null() { return None; }
    let ok = unsafe {
        if let Some(enc) = encoder.as_hal_mut::<wgpu::hal::api::Metal>() {
            let cb: *mut c_void = std::mem::transmute_copy(&enc.raw_command_buffer());
            if !cb.is_null() {
                let msp: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) = std::mem::transmute(objc_msgSend as *const ());
                let msu: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) = std::mem::transmute(objc_msgSend as *const ());
                msp(state.scaler, sel_registerName(c"setColorTexture:".as_ptr()), raw_in_ptr);
                msp(state.scaler, sel_registerName(c"setOutputTexture:".as_ptr()), raw_out_ptr);
                msu(state.scaler, sel_registerName(c"setInputContentWidth:".as_ptr()), in_size[0] as usize);
                msu(state.scaler, sel_registerName(c"setInputContentHeight:".as_ptr()), in_size[1] as usize);
                msp(state.scaler, sel_registerName(c"encodeToCommandBuffer:".as_ptr()), cb);
                true
            } else { false }
        } else { false }
    };
    if ok { Some(state.out_group.clone()) } else { None }
}
