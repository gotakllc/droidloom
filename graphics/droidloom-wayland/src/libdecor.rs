//! Narrow ownership boundary for libdecor's native Wayland toplevels.
//!
//! libdecor owns the xdg-surface/toplevel role. Callbacks only append plain
//! events; the presenter consumes them on its normal single-threaded turn.

use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::NonNull;

const ACTION_MOVE: u32 = 1 << 0;
const ACTION_RESIZE: u32 = 1 << 1;
const ACTION_MINIMIZE: u32 = 1 << 2;
const ACTION_FULLSCREEN: u32 = 1 << 3;
const ACTION_CLOSE: u32 = 1 << 4;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WindowState(u32);

impl WindowState {
    const MAXIMIZED: u32 = 1 << 1;
    const FULLSCREEN: u32 = 1 << 2;
    const TILED: u32 = (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6);
    const SUSPENDED: u32 = 1 << 7;

    pub const fn maximized(self) -> bool { self.0 & Self::MAXIMIZED != 0 }
    pub const fn fullscreen(self) -> bool { self.0 & Self::FULLSCREEN != 0 }
    pub const fn tiled(self) -> bool { self.0 & Self::TILED != 0 }
    pub const fn suspended(self) -> bool { self.0 & Self::SUSPENDED != 0 }
    pub const fn floating(self) -> bool { self.0 & (Self::MAXIMIZED | Self::FULLSCREEN | Self::TILED) == 0 }
}

#[repr(C)]
pub struct Context(c_void);
#[repr(C)]
pub struct Frame(c_void);
#[repr(C)]
struct Configuration(c_void);
#[repr(C)]
struct State(c_void);

#[repr(C)]
struct ContextInterface {
    error: Option<unsafe extern "C" fn(*mut Context, c_int, *const c_char)>,
    reserved: [Option<unsafe extern "C" fn()>; 10],
}

#[repr(C)]
struct FrameInterface {
    configure: Option<unsafe extern "C" fn(*mut Frame, *mut Configuration, *mut c_void)>,
    close: Option<unsafe extern "C" fn(*mut Frame, *mut c_void)>,
    commit: Option<unsafe extern "C" fn(*mut Frame, *mut c_void)>,
    dismiss_popup: Option<unsafe extern "C" fn(*mut Frame, *const c_char, *mut c_void)>,
    reserved: [Option<unsafe extern "C" fn()>; 10],
}

#[link(name = "decor-0")]
unsafe extern "C" {
    fn libdecor_new(display: *mut c_void, interface: *const ContextInterface) -> *mut Context;
    fn libdecor_unref(context: *mut Context);
    fn libdecor_dispatch(context: *mut Context, timeout: c_int) -> c_int;
    fn libdecor_get_fd(context: *mut Context) -> c_int;
    fn libdecor_decorate(
        context: *mut Context,
        surface: *mut c_void,
        interface: *const FrameInterface,
        user_data: *mut c_void,
    ) -> *mut Frame;
    fn libdecor_frame_unref(frame: *mut Frame);
    fn libdecor_frame_map(frame: *mut Frame);
    fn libdecor_frame_set_parent(frame: *mut Frame, parent: *mut Frame);
    fn libdecor_frame_set_fullscreen(frame: *mut Frame, output: *mut c_void);
    fn libdecor_frame_unset_fullscreen(frame: *mut Frame);
    fn libdecor_frame_set_title(frame: *mut Frame, title: *const c_char);
    fn libdecor_frame_set_app_id(frame: *mut Frame, app_id: *const c_char);
    fn libdecor_frame_set_capabilities(frame: *mut Frame, capabilities: u32);
    fn libdecor_frame_set_min_content_size(frame: *mut Frame, width: c_int, height: c_int);
    fn libdecor_frame_set_maximized(frame: *mut Frame);
    fn libdecor_configuration_get_content_size(
        configuration: *mut Configuration,
        frame: *mut Frame,
        width: *mut c_int,
        height: *mut c_int,
    ) -> bool;
    fn libdecor_configuration_get_window_state(
        configuration: *mut Configuration,
        state: *mut u32,
    ) -> bool;
    fn libdecor_state_new(width: c_int, height: c_int) -> *mut State;
    fn libdecor_state_free(state: *mut State);
    fn libdecor_frame_commit(
        frame: *mut Frame,
        state: *mut State,
        configuration: *mut Configuration,
    );
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    Configure { width: u32, height: u32, state: WindowState },
    Close,
    CommitSurface,
    Error(String),
}

struct CallbackState {
    width: u32,
    height: u32,
    events: VecDeque<Event>,
}

pub struct DecorContext(NonNull<Context>);

impl DecorContext {
    /// `display` must be the live libwayland display used by every surface.
    pub unsafe fn new(display: *mut c_void) -> Option<Self> {
        NonNull::new(unsafe { libdecor_new(display, &CONTEXT_INTERFACE) }).map(Self)
    }

    pub fn dispatch(&mut self) -> Result<(), ()> {
        (unsafe { libdecor_dispatch(self.0.as_ptr(), 0) } >= 0).then_some(()).ok_or(())
    }

    pub fn fd(&self) -> c_int {
        unsafe { libdecor_get_fd(self.0.as_ptr()) }
    }

    /// `surface` must be an unroled wl_surface from the same display.
    pub unsafe fn decorate(
        &mut self,
        surface: *mut c_void,
        title: &CStr,
        app_id: &CStr,
        initial_size: (u32, u32),
    ) -> Option<DecorFrame> {
        let callbacks = Box::new(CallbackState {
            width: initial_size.0,
            height: initial_size.1,
            events: VecDeque::new(),
        });
        let callbacks = NonNull::new(Box::into_raw(callbacks))?;
        let frame = NonNull::new(unsafe {
            libdecor_decorate(
                self.0.as_ptr(),
                surface,
                &FRAME_INTERFACE,
                callbacks.as_ptr().cast(),
            )
        });
        let Some(frame) = frame else {
            unsafe { drop(Box::from_raw(callbacks.as_ptr())) };
            return None;
        };
        unsafe {
            libdecor_frame_set_title(frame.as_ptr(), title.as_ptr());
            libdecor_frame_set_app_id(frame.as_ptr(), app_id.as_ptr());
            libdecor_frame_set_capabilities(
                frame.as_ptr(),
                ACTION_MOVE | ACTION_RESIZE | ACTION_MINIMIZE | ACTION_FULLSCREEN | ACTION_CLOSE,
            );
            libdecor_frame_set_min_content_size(frame.as_ptr(), 1, 1);
            libdecor_frame_map(frame.as_ptr());
        }
        Some(DecorFrame { frame, callbacks })
    }
}

impl Drop for DecorContext {
    fn drop(&mut self) {
        unsafe { libdecor_unref(self.0.as_ptr()) };
    }
}

pub struct DecorFrame {
    frame: NonNull<Frame>,
    callbacks: NonNull<CallbackState>,
}

impl DecorFrame {
    pub fn drain(&mut self) -> impl Iterator<Item = Event> + '_ {
        unsafe { self.callbacks.as_mut() }.events.drain(..)
    }

    pub fn set_parent(&mut self, parent: Option<&DecorFrame>) {
        unsafe { libdecor_frame_set_parent(self.frame.as_ptr(), parent.map_or(std::ptr::null_mut(), |p| p.frame.as_ptr())) }
    }
    pub fn fullscreen(&mut self) { unsafe { libdecor_frame_set_fullscreen(self.frame.as_ptr(), std::ptr::null_mut()) } }
    pub fn unfullscreen(&mut self) { unsafe { libdecor_frame_unset_fullscreen(self.frame.as_ptr()) } }
    pub fn maximize(&mut self) { unsafe { libdecor_frame_set_maximized(self.frame.as_ptr()) } }
}

impl Drop for DecorFrame {
    fn drop(&mut self) {
        unsafe {
            libdecor_frame_unref(self.frame.as_ptr());
            drop(Box::from_raw(self.callbacks.as_ptr()));
        }
    }
}

unsafe extern "C" fn configure(
    frame: *mut Frame,
    configuration: *mut Configuration,
    data: *mut c_void,
) {
    let state = unsafe { &mut *data.cast::<CallbackState>() };
    let (mut width, mut height) = (state.width as c_int, state.height as c_int);
    unsafe { libdecor_configuration_get_content_size(configuration, frame, &mut width, &mut height) };
    let (width, height) = (width.max(1) as u32, height.max(1) as u32);
    let mut window_state = 0;
    unsafe { libdecor_configuration_get_window_state(configuration, &mut window_state) };
    let content = unsafe { libdecor_state_new(width as c_int, height as c_int) };
    if content.is_null() {
        state.events.push_back(Event::Error("libdecor could not allocate state".into()));
        return;
    }
    unsafe {
        libdecor_frame_commit(frame, content, configuration);
        libdecor_state_free(content);
    }
    state.width = width;
    state.height = height;
    state.events.push_back(Event::Configure { width, height, state: WindowState(window_state) });
}

unsafe extern "C" fn close(_: *mut Frame, data: *mut c_void) {
    unsafe { &mut *data.cast::<CallbackState>() }.events.push_back(Event::Close);
}

unsafe extern "C" fn commit(_: *mut Frame, data: *mut c_void) {
    unsafe { &mut *data.cast::<CallbackState>() }.events.push_back(Event::CommitSurface);
}

unsafe extern "C" fn dismiss(_: *mut Frame, _: *const c_char, _: *mut c_void) {}

unsafe extern "C" fn error(_: *mut Context, _: c_int, message: *const c_char) {
    let message = if message.is_null() { "unknown libdecor error" } else { unsafe { CStr::from_ptr(message) }.to_str().unwrap_or("invalid libdecor error") };
    eprintln!("Droidloom libdecor: {message}");
}

static CONTEXT_INTERFACE: ContextInterface = ContextInterface { error: Some(error), reserved: [None; 10] };
static FRAME_INTERFACE: FrameInterface = FrameInterface {
    configure: Some(configure), close: Some(close), commit: Some(commit),
    dismiss_popup: Some(dismiss), reserved: [None; 10],
};

// Context and frames are confined to the presenter's single Wayland thread.

#[cfg(test)]
mod tests {
    use super::WindowState;

    #[test]
    fn compositor_state_classifies_floating_and_fixed_geometry() {
        let floating = WindowState(1);
        assert!(floating.floating());
        assert!(!floating.suspended());

        let maximized = WindowState((1 << 1) | (1 << 7));
        assert!(maximized.maximized());
        assert!(maximized.suspended());
        assert!(!maximized.floating());

        let tiled = WindowState(1 << 4);
        assert!(tiled.tiled());
        assert!(!tiled.floating());
    }
}
