//! The Windows clipboard. The scripted test window gets a pretend one, to leave the real one alone.

use std::path::PathBuf;

#[cfg(not(feature = "drive"))]
mod real {
    use super::PathBuf;
    use arboard::Clipboard;

    pub fn text() -> String {
        Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default()
    }
    pub fn set_text(t: String) -> Result<(), String> {
        Clipboard::new().and_then(|mut c| c.set_text(t)).map_err(|e| e.to_string())
    }
    pub fn files() -> Vec<PathBuf> {
        Clipboard::new().and_then(|mut c| c.get().file_list()).unwrap_or_default()
    }
    pub fn set_files(v: Vec<PathBuf>) -> Result<(), String> {
        Clipboard::new().and_then(|mut c| c.set().file_list(&v)).map_err(|e| e.to_string())
    }
}
#[cfg(not(feature = "drive"))]
pub use real::*;

#[cfg(feature = "drive")]
mod pretend {
    use super::PathBuf;
    use parking_lot::Mutex;
    static NOW: Mutex<(String, Vec<PathBuf>)> = Mutex::new((String::new(), vec![]));

    pub fn text() -> String {
        NOW.lock().0.clone()
    }
    pub fn set_text(t: String) -> Result<(), String> {
        *NOW.lock() = (t, vec![]);
        Ok(())
    }
    pub fn files() -> Vec<PathBuf> {
        NOW.lock().1.clone()
    }
    pub fn set_files(v: Vec<PathBuf>) -> Result<(), String> {
        *NOW.lock() = (String::new(), v);
        Ok(())
    }
}
#[cfg(feature = "drive")]
pub use pretend::*;
