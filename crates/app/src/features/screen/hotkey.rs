//! The key that takes back every app the user let agents use, from
//! anywhere: Ctrl+Alt+Esc on Windows (`RegisterHotKey`), held only while
//! an app is approved. Windows' own shortcuts don't use it (Task Manager is
//! Ctrl+Shift+Esc). macOS and Linux have no global key in this change: the
//! Stop button in the app's title bar does the same there.

/// The key, as the app shows it; `None` where there is none.
pub const LABEL: Option<&str> = if cfg!(windows) {
    Some("Ctrl+Alt+Esc")
} else {
    None
};

#[cfg(windows)]
pub use imp::Hotkey;

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_ESCAPE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
    };

    const ID: i32 = 0x5C4E;

    /// The key, registered on a thread of its own that sends to `pressed`
    /// each time it's pressed; dropping it unregisters the key.
    pub struct Hotkey {
        thread: u32,
    }

    impl Hotkey {
        /// `None` when another program holds the key.
        pub fn start(pressed: async_channel::Sender<()>) -> Option<Hotkey> {
            let (started, thread) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("screen-hotkey".into())
                .spawn(move || {
                    let mut msg = MSG::default();
                    // The thread's message queue, for the quit message.
                    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
                    let registered = unsafe {
                        RegisterHotKey(
                            None,
                            ID,
                            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                            u32::from(VK_ESCAPE.0),
                        )
                    }
                    .is_ok();
                    let _ = started.send(registered.then(|| unsafe { GetCurrentThreadId() }));
                    if !registered {
                        return;
                    }
                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                        if msg.message == WM_HOTKEY && pressed.send_blocking(()).is_err() {
                            break;
                        }
                    }
                    let _ = unsafe { UnregisterHotKey(None, ID) };
                })
                .ok()?;
            thread.recv().ok().flatten().map(|thread| Hotkey { thread })
        }
    }

    impl Drop for Hotkey {
        fn drop(&mut self) {
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
    }
}

/// No global key here (never made): the Stop button does it.
#[cfg(not(windows))]
pub enum Hotkey {}

#[cfg(not(windows))]
impl Hotkey {
    pub fn start(_pressed: async_channel::Sender<()>) -> Option<Hotkey> {
        None
    }
}
