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
