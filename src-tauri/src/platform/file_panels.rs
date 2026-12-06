//! Standard save and open panels, for whole files rather than one reply, and
//! the alert that says when one of them did not work out.
//!
//! The share sheet already runs an `NSSavePanel` for a single response. Chat
//! export and import need the same two panels for a whole conversation. The
//! menu bar opens them, with or without a Juno window on screen.
//!
//! Everything AppKit runs on the main thread; these functions only dispatch.

#[cfg(target_os = "macos")]
mod imp {
    use cocoa::base::{id, nil, YES};
    use cocoa::foundation::NSString;
    use objc::{class, msg_send, sel, sel_impl};
    use tracing::info;

    const NS_MODAL_RESPONSE_OK: isize = 1;

    /// An autoreleased `NSString`.
    unsafe fn ns_string(text: &str) -> id {
        let string = NSString::alloc(nil).init_str(text);
        msg_send![string, autorelease]
    }

    /// Read an `NSString` back into Rust.
    unsafe fn rust_string(value: id) -> String {
        if value == nil {
            return String::new();
        }
        let bytes: *const std::os::raw::c_char = msg_send![value, UTF8String];
        std::ffi::CStr::from_ptr(bytes)
            .to_string_lossy()
            .into_owned()
    }

    /// SAFETY: main thread only. Cancel is not an error.
    pub unsafe fn save(suggested_name: &str, contents: &str) -> Result<(), String> {
        let panel: id = msg_send![class!(NSSavePanel), savePanel];
        let _: () = msg_send![panel, setNameFieldStringValue: ns_string(suggested_name)];
        let _: () = msg_send![panel, setCanCreateDirectories: YES];
        let response: isize = msg_send![panel, runModal];
        if response != NS_MODAL_RESPONSE_OK {
            return Ok(());
        }
        let url: id = msg_send![panel, URL];
        if url == nil {
            return Ok(());
        }
        let path = rust_string(msg_send![url, path]);
        std::fs::write(&path, contents).map_err(|e| format!("Couldn't write {path}: {e}"))?;
        info!("[FilePanels] Wrote {path}");
        Ok(())
    }

    /// SAFETY: main thread only. `None` means the person pressed Cancel.
    pub unsafe fn open() -> Result<Option<String>, String> {
        let panel: id = msg_send![class!(NSOpenPanel), openPanel];
        let _: () = msg_send![panel, setCanChooseFiles: YES];
        let response: isize = msg_send![panel, runModal];
        if response != NS_MODAL_RESPONSE_OK {
            return Ok(None);
        }
        let url: id = msg_send![panel, URL];
        if url == nil {
            return Ok(None);
        }
        let path = rust_string(msg_send![url, path]);
        std::fs::read_to_string(&path)
            .map(Some)
            .map_err(|e| format!("Couldn't read {path}: {e}"))
    }

    /// SAFETY: main thread only.
    pub unsafe fn alert(title: &str, detail: &str) {
        let alert: id = msg_send![class!(NSAlert), new];
        let alert: id = msg_send![alert, autorelease];
        let _: () = msg_send![alert, setMessageText: ns_string(title)];
        let _: () = msg_send![alert, setInformativeText: ns_string(detail)];
        let _: isize = msg_send![alert, runModal];
    }
}

/// Write `contents` wherever the person chooses.
pub async fn save_chat_export(app: tauri::AppHandle, contents: String) -> Result<(), String> {
    run_on_main(app, move || {
        let name = format!(
            "Juno chat {}.json",
            chrono::Local::now().format("%Y-%m-%d %H.%M")
        );
        // SAFETY: dispatched to the main thread just above.
        #[cfg(target_os = "macos")]
        unsafe {
            imp::save(&name, &contents)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (name, contents);
            Err("Saving a chat is only implemented on macOS".to_string())
        }
    })
    .await?
}

/// Read back a file the person chooses, or `None` if they pressed Cancel.
/// `commands::conversations::import_chat` decides what it means.
pub async fn choose_chat_file(app: tauri::AppHandle) -> Result<Option<String>, String> {
    run_on_main(app, || {
        // SAFETY: dispatched to the main thread just above.
        #[cfg(target_os = "macos")]
        unsafe {
            imp::open()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err("Opening a chat is only implemented on macOS".to_string())
        }
    })
    .await?
}

/// Say something in a standard alert, for when no window is there to say it.
pub async fn alert(
    app: tauri::AppHandle,
    title: &'static str,
    detail: String,
) -> Result<(), String> {
    run_on_main(app, move || {
        // SAFETY: dispatched to the main thread just above.
        #[cfg(target_os = "macos")]
        unsafe {
            imp::alert(title, &detail)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (title, detail);
        }
    })
    .await
}

/// Run a panel on the main thread and wait for what the person chose.
async fn run_on_main<T, F>(app: tauri::AppHandle, work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        // The receiver is only dropped if the caller went away, which is not
        // worth reporting: the panel still did what it was told.
        let _ = tx.send(work());
    })
    .map_err(|e| format!("Could not show the file panel: {e}"))?;
    rx.await
        .map_err(|_| "The file panel closed without answering".to_string())
}
