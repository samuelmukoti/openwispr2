//! Platform adapters for paste-and-restore insertion.
//!
//! Adapters only: the sequencing (wait for modifiers, save, write, paste,
//! restore) is [`openwispr_core::insert::PasteInserter`], tested on Linux with
//! fakes. This module provides:
//!
//! - [`TauriClipboard`]: [`ClipboardPort`] over `tauri-plugin-clipboard-manager`.
//! - [`EnigoKeyboard`]: [`KeyboardPort`] over enigo, plus `GetAsyncKeyState`
//!   on Windows for the modifier check.
//!
//! Both block (the inserter sleeps between steps), so the pipeline calls the
//! inserter through `spawn_blocking`, never on the main thread.

use enigo::{Direction, Enigo, InputError, Key, Keyboard, Settings};
use openwispr_core::insert::{ClipboardImage, ClipboardPort, KeyboardPort};
use openwispr_core::InsertError;
use tauri::image::Image;
use tauri::{AppHandle, Runtime};
use tauri_plugin_clipboard_manager::ClipboardExt;

/// Virtual-key code of the V key (`VK_V`). Layout-independent, unlike
/// `Key::Unicode('v')`, which goes through `VkKeyScanExW` on the active layout
/// and never produces Ctrl+V on Cyrillic or Greek layouts.
pub const VK_V: u32 = 0x56;

/// [`ClipboardPort`] backed by the clipboard-manager plugin. The plugin must
/// be registered on the builder (see [`crate::run`]).
pub struct TauriClipboard<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> TauriClipboard<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }
}

fn clipboard_error(err: tauri_plugin_clipboard_manager::Error) -> InsertError {
    InsertError::Clipboard(err.to_string())
}

/// Checks that `rgba` holds exactly `width * height` RGBA8 pixels.
fn check_image(image: &ClipboardImage) -> Result<(), InsertError> {
    let expected = u64::from(image.width) * u64::from(image.height) * 4;
    if image.rgba.len() as u64 == expected {
        Ok(())
    } else {
        Err(InsertError::Clipboard(format!(
            "image data is {} bytes, expected {expected} for {}x{} RGBA",
            image.rgba.len(),
            image.width,
            image.height
        )))
    }
}

impl<R: Runtime> ClipboardPort for TauriClipboard<R> {
    fn read_text(&self) -> Result<String, InsertError> {
        self.app.clipboard().read_text().map_err(clipboard_error)
    }

    fn read_image(&self) -> Result<ClipboardImage, InsertError> {
        let image = self.app.clipboard().read_image().map_err(clipboard_error)?;
        let image = ClipboardImage {
            width: image.width(),
            height: image.height(),
            rgba: image.rgba().to_vec(),
        };
        check_image(&image)?;
        Ok(image)
    }

    fn write_text(&self, text: &str) -> Result<(), InsertError> {
        self.app
            .clipboard()
            .write_text(text)
            .map_err(clipboard_error)
    }

    fn write_image(&self, image: &ClipboardImage) -> Result<(), InsertError> {
        check_image(image)?;
        let image = Image::new(&image.rgba, image.width, image.height);
        self.app
            .clipboard()
            .write_image(&image)
            .map_err(clipboard_error)
    }

    fn clear(&self) -> Result<(), InsertError> {
        self.app.clipboard().clear().map_err(clipboard_error)
    }
}

/// Maps enigo errors. `Simulate` is what `SendInput` reports when UIPI drops
/// the events (elevated target window).
fn input_error(err: InputError) -> InsertError {
    match err {
        InputError::Simulate(_) => InsertError::Blocked,
        other => InsertError::Keyboard(other.to_string()),
    }
}

/// Holds Ctrl down for the paste chord and releases it on drop, so an error
/// (or a panic) between press and release never leaves Ctrl stuck.
struct CtrlGuard<'a, K: Keyboard> {
    keyboard: &'a mut K,
    released: bool,
}

impl<'a, K: Keyboard> CtrlGuard<'a, K> {
    /// Presses Ctrl. The guard exists before the press, so even a partially
    /// sent press is followed by a release.
    fn press(keyboard: &'a mut K) -> Result<Self, InsertError> {
        let guard = Self {
            keyboard,
            released: false,
        };
        guard
            .keyboard
            .key(Key::Control, Direction::Press)
            .map_err(input_error)?;
        Ok(guard)
    }

    /// Releases Ctrl and reports the result. On failure, drop tries again.
    fn release(mut self) -> Result<(), InsertError> {
        let result = self.keyboard.key(Key::Control, Direction::Release);
        self.released = result.is_ok();
        result.map_err(input_error)
    }
}

impl<K: Keyboard> Drop for CtrlGuard<'_, K> {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        if let Err(err) = self.keyboard.key(Key::Control, Direction::Release) {
            tracing::warn!(error = %err, "failed to release Ctrl after the paste chord");
        }
    }
}

/// Ctrl press, VK_V click, Ctrl release. Ctrl is released on every path.
fn paste_chord(keyboard: &mut impl Keyboard) -> Result<(), InsertError> {
    let ctrl = CtrlGuard::press(keyboard)?;
    ctrl.keyboard
        .key(Key::Other(VK_V), Direction::Click)
        .map_err(input_error)?;
    ctrl.release()
}

/// Modifiers released by [`KeyboardPort::release_all_modifiers`]. Both the
/// generic and the side-specific keys, because a stuck right Ctrl isn't
/// cleared by a generic Ctrl key-up.
fn modifier_keys() -> Vec<Key> {
    let common = [
        Key::Control,
        Key::Shift,
        Key::Alt,
        Key::Meta,
        Key::LControl,
        Key::RControl,
        Key::LShift,
        Key::RShift,
    ];
    #[cfg(windows)]
    let platform = [Key::LMenu, Key::RMenu, Key::LWin, Key::RWin];
    #[cfg(not(windows))]
    let platform: [Key; 0] = [];
    common.into_iter().chain(platform).collect()
}

/// Sends a key-up for every modifier, continuing past failures. Returns the
/// first error.
fn release_modifiers(keyboard: &mut impl Keyboard) -> Result<(), InsertError> {
    let mut first_error = None;
    for key in modifier_keys() {
        if let Err(err) = keyboard.key(key, Direction::Release) {
            first_error.get_or_insert(err);
        }
    }
    first_error.map_or(Ok(()), |err| Err(input_error(err)))
}

/// [`KeyboardPort`] backed by enigo. A fresh [`Enigo`] is created for every
/// call, so no input connection outlives an insertion.
#[derive(Debug, Clone, Copy, Default)]
pub struct EnigoKeyboard;

impl EnigoKeyboard {
    pub fn new() -> Self {
        Self
    }

    fn enigo() -> Result<Enigo, InsertError> {
        Enigo::new(&Settings::default()).map_err(|err| InsertError::Keyboard(err.to_string()))
    }
}

impl KeyboardPort for EnigoKeyboard {
    fn send_paste(&self) -> Result<(), InsertError> {
        paste_chord(&mut Self::enigo()?)
    }

    fn type_text(&self, text: &str) -> Result<(), InsertError> {
        Self::enigo()?.text(text).map_err(input_error)
    }

    fn modifiers_down(&self) -> bool {
        platform::modifiers_down()
    }

    fn release_all_modifiers(&self) -> Result<(), InsertError> {
        release_modifiers(&mut Self::enigo()?)
    }
}

#[cfg(windows)]
mod platform {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };

    const MODIFIERS: [VIRTUAL_KEY; 5] = [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN];

    /// `true` while any modifier is physically down. The most significant bit
    /// of `GetAsyncKeyState` is the current "down" state, so a down key reads
    /// as negative.
    pub fn modifiers_down() -> bool {
        MODIFIERS.iter().any(|vk| {
            // SAFETY: GetAsyncKeyState takes a plain virtual-key code and has
            // no memory-safety preconditions.
            unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 }
        })
    }
}

#[cfg(not(windows))]
mod platform {
    /// No modifier-state query outside Windows, so the inserter never waits.
    pub fn modifiers_down() -> bool {
        false
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Records key events. Fails the `fail_at`-th event (0-based) with `error`.
    #[derive(Default)]
    struct FakeEnigo {
        events: Vec<(Key, Direction)>,
        fail_at: Option<usize>,
        error: Option<InputError>,
    }

    impl FakeEnigo {
        fn failing(fail_at: usize, error: InputError) -> Self {
            Self {
                fail_at: Some(fail_at),
                error: Some(error),
                ..Self::default()
            }
        }
    }

    impl Keyboard for FakeEnigo {
        fn fast_text(&mut self, _text: &str) -> enigo::InputResult<Option<()>> {
            Ok(None)
        }

        fn key(&mut self, key: Key, direction: Direction) -> enigo::InputResult<()> {
            let index = self.events.len();
            self.events.push((key, direction));
            match (self.fail_at, &self.error) {
                (Some(at), Some(err)) if at == index => Err(err.clone()),
                _ => Ok(()),
            }
        }

        fn raw(&mut self, _keycode: u16, _direction: Direction) -> enigo::InputResult<()> {
            unreachable!("the adapters never send raw scancodes")
        }
    }

    fn ctrl_released(events: &[(Key, Direction)]) -> bool {
        events.last() == Some(&(Key::Control, Direction::Release))
    }

    #[test]
    fn paste_chord_is_ctrl_plus_vk_v() {
        let mut fake = FakeEnigo::default();
        paste_chord(&mut fake).unwrap();
        assert_eq!(
            fake.events,
            vec![
                (Key::Control, Direction::Press),
                (Key::Other(0x56), Direction::Click),
                (Key::Control, Direction::Release),
            ]
        );
    }

    #[test]
    fn paste_chord_never_uses_a_layout_dependent_v() {
        let mut fake = FakeEnigo::default();
        paste_chord(&mut fake).unwrap();
        assert!(!fake
            .events
            .iter()
            .any(|(key, _)| matches!(key, Key::Unicode(_))));
    }

    #[test]
    fn ctrl_is_released_when_the_v_click_is_blocked() {
        let mut fake = FakeEnigo::failing(1, InputError::Simulate("blocked by UIPI"));
        assert_eq!(paste_chord(&mut fake), Err(InsertError::Blocked));
        assert!(ctrl_released(&fake.events));
    }

    #[test]
    fn ctrl_is_released_when_the_press_fails() {
        let mut fake = FakeEnigo::failing(0, InputError::Simulate("blocked by UIPI"));
        assert_eq!(paste_chord(&mut fake), Err(InsertError::Blocked));
        assert_eq!(fake.events.len(), 2);
        assert!(ctrl_released(&fake.events));
    }

    #[test]
    fn a_failed_release_is_retried_and_reported() {
        let mut fake = FakeEnigo::failing(2, InputError::Simulate("blocked by UIPI"));
        assert_eq!(paste_chord(&mut fake), Err(InsertError::Blocked));
        assert_eq!(fake.events.len(), 4);
        assert!(ctrl_released(&fake.events));
    }

    #[test]
    fn simulate_maps_to_blocked_and_other_errors_to_keyboard() {
        assert_eq!(
            input_error(InputError::Simulate("blocked by UIPI")),
            InsertError::Blocked
        );
        assert!(matches!(
            input_error(InputError::InvalidInput("the text contained a null byte")),
            InsertError::Keyboard(_)
        ));
    }

    #[test]
    fn release_all_modifiers_releases_every_modifier_despite_errors() {
        let mut fake = FakeEnigo::failing(0, InputError::Simulate("blocked by UIPI"));
        assert_eq!(release_modifiers(&mut fake), Err(InsertError::Blocked));
        let released: Vec<Key> = fake.events.iter().map(|(key, _)| *key).collect();
        assert_eq!(released, modifier_keys());
        assert!(fake
            .events
            .iter()
            .all(|(_, direction)| *direction == Direction::Release));
        for key in [Key::LWin, Key::RWin, Key::LMenu, Key::RMenu] {
            assert!(released.contains(&key));
        }
    }

    #[test]
    fn clipboard_image_size_is_checked() {
        let ok = ClipboardImage {
            width: 2,
            height: 1,
            rgba: vec![0; 8],
        };
        assert!(check_image(&ok).is_ok());
        let short = ClipboardImage {
            rgba: vec![0; 7],
            ..ok
        };
        assert!(matches!(
            check_image(&short),
            Err(InsertError::Clipboard(_))
        ));
    }
}
