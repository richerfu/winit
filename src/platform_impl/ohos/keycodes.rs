use openharmony_ability::xcomponent::KeyCode as Keycode;
use smol_str::SmolStr;

use crate::event::ElementState;
use crate::keyboard::{
    Key, KeyCode, KeyLocation, ModifiersState, NamedKey, NativeKey, NativeKeyCode, PhysicalKey,
};

pub fn to_physical_key(keycode: Keycode) -> PhysicalKey {
    PhysicalKey::Code(match keycode {
        Keycode::A => KeyCode::KeyA,
        Keycode::B => KeyCode::KeyB,
        Keycode::C => KeyCode::KeyC,
        Keycode::D => KeyCode::KeyD,
        Keycode::E => KeyCode::KeyE,
        Keycode::F => KeyCode::KeyF,
        Keycode::G => KeyCode::KeyG,
        Keycode::H => KeyCode::KeyH,
        Keycode::I => KeyCode::KeyI,
        Keycode::J => KeyCode::KeyJ,
        Keycode::K => KeyCode::KeyK,
        Keycode::L => KeyCode::KeyL,
        Keycode::M => KeyCode::KeyM,
        Keycode::N => KeyCode::KeyN,
        Keycode::O => KeyCode::KeyO,
        Keycode::P => KeyCode::KeyP,
        Keycode::Q => KeyCode::KeyQ,
        Keycode::R => KeyCode::KeyR,
        Keycode::S => KeyCode::KeyS,
        Keycode::T => KeyCode::KeyT,
        Keycode::U => KeyCode::KeyU,
        Keycode::V => KeyCode::KeyV,
        Keycode::W => KeyCode::KeyW,
        Keycode::X => KeyCode::KeyX,
        Keycode::Y => KeyCode::KeyY,
        Keycode::Z => KeyCode::KeyZ,

        Keycode::Key0 => KeyCode::Digit0,
        Keycode::Key1 => KeyCode::Digit1,
        Keycode::Key2 => KeyCode::Digit2,
        Keycode::Key3 => KeyCode::Digit3,
        Keycode::Key4 => KeyCode::Digit4,
        Keycode::Key5 => KeyCode::Digit5,
        Keycode::Key6 => KeyCode::Digit6,
        Keycode::Key7 => KeyCode::Digit7,
        Keycode::Key8 => KeyCode::Digit8,
        Keycode::Key9 => KeyCode::Digit9,

        Keycode::Numpad0 => KeyCode::Numpad0,
        Keycode::Numpad1 => KeyCode::Numpad1,
        Keycode::Numpad2 => KeyCode::Numpad2,
        Keycode::Numpad3 => KeyCode::Numpad3,
        Keycode::Numpad4 => KeyCode::Numpad4,
        Keycode::Numpad5 => KeyCode::Numpad5,
        Keycode::Numpad6 => KeyCode::Numpad6,
        Keycode::Numpad7 => KeyCode::Numpad7,
        Keycode::Numpad8 => KeyCode::Numpad8,
        Keycode::Numpad9 => KeyCode::Numpad9,

        Keycode::NumpadAdd => KeyCode::NumpadAdd,
        Keycode::NumpadSubtract => KeyCode::NumpadSubtract,
        Keycode::NumpadMultiply => KeyCode::NumpadMultiply,
        Keycode::NumpadDivide => KeyCode::NumpadDivide,
        Keycode::NumpadEnter => KeyCode::NumpadEnter,
        Keycode::NumpadEquals => KeyCode::NumpadEqual,
        Keycode::NumpadComma => KeyCode::NumpadComma,
        Keycode::NumpadDot => KeyCode::NumpadDecimal,
        Keycode::NumLock => KeyCode::NumLock,

        Keycode::DpadLeft => KeyCode::ArrowLeft,
        Keycode::DpadRight => KeyCode::ArrowRight,
        Keycode::DpadUp => KeyCode::ArrowUp,
        Keycode::DpadDown => KeyCode::ArrowDown,

        Keycode::F1 => KeyCode::F1,
        Keycode::F2 => KeyCode::F2,
        Keycode::F3 => KeyCode::F3,
        Keycode::F4 => KeyCode::F4,
        Keycode::F5 => KeyCode::F5,
        Keycode::F6 => KeyCode::F6,
        Keycode::F7 => KeyCode::F7,
        Keycode::F8 => KeyCode::F8,
        Keycode::F9 => KeyCode::F9,
        Keycode::F10 => KeyCode::F10,
        Keycode::F11 => KeyCode::F11,
        Keycode::F12 => KeyCode::F12,

        Keycode::Space => KeyCode::Space,
        Keycode::Escape => KeyCode::Escape,
        Keycode::Enter => KeyCode::Enter, // not on the Numpad
        Keycode::Tab => KeyCode::Tab,

        Keycode::PageUp => KeyCode::PageUp,
        Keycode::PageDown => KeyCode::PageDown,
        Keycode::MoveHome => KeyCode::Home,
        Keycode::MoveEnd => KeyCode::End,
        Keycode::Insert => KeyCode::Insert,

        Keycode::Del => KeyCode::Backspace, // Backspace (above Enter)
        Keycode::ForwardDel => KeyCode::Delete, // Delete (below Insert)

        Keycode::Copy => KeyCode::Copy,
        Keycode::Paste => KeyCode::Paste,
        Keycode::Cut => KeyCode::Cut,

        Keycode::VolumeUp => KeyCode::AudioVolumeUp,
        Keycode::VolumeDown => KeyCode::AudioVolumeDown,
        Keycode::VolumeMute => KeyCode::AudioVolumeMute,
        // Keycode::Mute => None, // Microphone mute
        Keycode::MediaPlayPause => KeyCode::MediaPlayPause,
        Keycode::MediaStop => KeyCode::MediaStop,
        Keycode::MediaNext => KeyCode::MediaTrackNext,
        Keycode::MediaPrevious => KeyCode::MediaTrackPrevious,

        Keycode::Plus => KeyCode::Equal,
        Keycode::Minus => KeyCode::Minus,
        // Winit doesn't differentiate both '+' and '=', considering they are usually
        // on the same physical key
        Keycode::Equals => KeyCode::Equal,
        Keycode::Semicolon => KeyCode::Semicolon,
        Keycode::Slash => KeyCode::Slash,
        Keycode::Backslash => KeyCode::Backslash,
        Keycode::Comma => KeyCode::Comma,
        Keycode::Period => KeyCode::Period,
        Keycode::Apostrophe => KeyCode::Quote,
        Keycode::Grave => KeyCode::Backquote,

        // Winit doesn't expose a SysRq code, so map to PrintScreen since it's
        // usually the same physical key
        Keycode::SysRq => KeyCode::PrintScreen,
        // These are usually the same (Pause/Break)
        Keycode::Break => KeyCode::Pause,
        // These are exactly the same
        Keycode::ScrollLock => KeyCode::ScrollLock,

        Keycode::Yen => KeyCode::IntlYen,
        // OpenHarmony not support yet
        // Keycode::Hanguel => KeyCode::Lang1,
        Keycode::KatakanaHiragana => KeyCode::KanaMode,

        Keycode::CtrlLeft => KeyCode::ControlLeft,
        Keycode::CtrlRight => KeyCode::ControlRight,

        Keycode::ShiftLeft => KeyCode::ShiftLeft,
        Keycode::ShiftRight => KeyCode::ShiftRight,

        Keycode::AltLeft => KeyCode::AltLeft,
        Keycode::AltRight => KeyCode::AltRight,

        Keycode::MetaLeft => KeyCode::SuperLeft,
        Keycode::MetaRight => KeyCode::SuperRight,

        Keycode::LeftBracket => KeyCode::BracketLeft,
        Keycode::RightBracket => KeyCode::BracketRight,

        Keycode::Power => KeyCode::Power,
        Keycode::Sleep => KeyCode::Sleep, // what about SoftSleep?
        Keycode::Wakeup => KeyCode::WakeUp,

        keycode => return PhysicalKey::Unidentified(NativeKeyCode::Ohos(keycode.into())),
    })
}

pub fn to_logical(keycode: Keycode) -> Key {
    use openharmony_ability::xcomponent::KeyCode::*;

    let native = NativeKey::Ohos(u32::from(keycode));

    match keycode {
        // Using `BrowserHome` instead of `GoHome` according to
        // https://developer.mozilla.org/en-US/docs/Web/API/KeyboardEvent/key/Key_Values
        Home => Key::Named(NamedKey::BrowserHome),
        Back => Key::Named(NamedKey::BrowserBack),

        //-------------------------------------------------------------------------------
        // These should be redundant because they should have already been matched
        // as `KeyMapChar::Unicode`, but also matched here as a fallback
        Key0 => Key::Character("0".into()),
        Key1 => Key::Character("1".into()),
        Key2 => Key::Character("2".into()),
        Key3 => Key::Character("3".into()),
        Key4 => Key::Character("4".into()),
        Key5 => Key::Character("5".into()),
        Key6 => Key::Character("6".into()),
        Key7 => Key::Character("7".into()),
        Key8 => Key::Character("8".into()),
        Key9 => Key::Character("9".into()),
        Star => Key::Character("*".into()),
        Pound => Key::Character("#".into()),
        A => Key::Character("a".into()),
        B => Key::Character("b".into()),
        C => Key::Character("c".into()),
        D => Key::Character("d".into()),
        E => Key::Character("e".into()),
        F => Key::Character("f".into()),
        G => Key::Character("g".into()),
        H => Key::Character("h".into()),
        I => Key::Character("i".into()),
        J => Key::Character("j".into()),
        K => Key::Character("k".into()),
        L => Key::Character("l".into()),
        M => Key::Character("m".into()),
        N => Key::Character("n".into()),
        O => Key::Character("o".into()),
        P => Key::Character("p".into()),
        Q => Key::Character("q".into()),
        R => Key::Character("r".into()),
        S => Key::Character("s".into()),
        T => Key::Character("t".into()),
        U => Key::Character("u".into()),
        V => Key::Character("v".into()),
        W => Key::Character("w".into()),
        X => Key::Character("x".into()),
        Y => Key::Character("y".into()),
        Z => Key::Character("z".into()),
        Comma => Key::Character(",".into()),
        Period => Key::Character(".".into()),
        Grave => Key::Character("`".into()),
        Minus => Key::Character("-".into()),
        Equals => Key::Character("=".into()),
        LeftBracket => Key::Character("[".into()),
        RightBracket => Key::Character("]".into()),
        Backslash => Key::Character("\\".into()),
        Semicolon => Key::Character(";".into()),
        Apostrophe => Key::Character("'".into()),
        Slash => Key::Character("/".into()),
        At => Key::Character("@".into()),
        Plus => Key::Character("+".into()),
        //-------------------------------------------------------------------------------
        DpadUp => Key::Named(NamedKey::ArrowUp),
        DpadDown => Key::Named(NamedKey::ArrowDown),
        DpadLeft => Key::Named(NamedKey::ArrowLeft),
        DpadRight => Key::Named(NamedKey::ArrowRight),
        DpadCenter => Key::Named(NamedKey::Enter),

        VolumeUp => Key::Named(NamedKey::AudioVolumeUp),
        VolumeDown => Key::Named(NamedKey::AudioVolumeDown),
        Power => Key::Named(NamedKey::Power),
        Camera => Key::Named(NamedKey::Camera),
        AltLeft => Key::Named(NamedKey::Alt),
        AltRight => Key::Named(NamedKey::Alt),
        ShiftLeft => Key::Named(NamedKey::Shift),
        ShiftRight => Key::Named(NamedKey::Shift),
        Tab => Key::Named(NamedKey::Tab),
        Space => Key::Named(NamedKey::Space),
        Sym => Key::Named(NamedKey::Symbol),
        Explorer => Key::Named(NamedKey::LaunchWebBrowser),
        Envelope => Key::Named(NamedKey::LaunchMail),
        Enter => Key::Named(NamedKey::Enter),
        Del => Key::Named(NamedKey::Backspace),

        MediaPlayPause => Key::Named(NamedKey::MediaPlayPause),
        MediaStop => Key::Named(NamedKey::MediaStop),
        MediaNext => Key::Named(NamedKey::MediaTrackNext),
        MediaPrevious => Key::Named(NamedKey::MediaTrackPrevious),
        MediaRewind => Key::Named(NamedKey::MediaRewind),
        MediaFastForward => Key::Named(NamedKey::MediaFastForward),
        Mute => Key::Named(NamedKey::MicrophoneVolumeMute),
        PageUp => Key::Named(NamedKey::PageUp),
        PageDown => Key::Named(NamedKey::PageDown),

        Escape => Key::Named(NamedKey::Escape),
        ForwardDel => Key::Named(NamedKey::Delete),
        CtrlLeft => Key::Named(NamedKey::Control),
        CtrlRight => Key::Named(NamedKey::Control),
        CapsLock => Key::Named(NamedKey::CapsLock),
        ScrollLock => Key::Named(NamedKey::ScrollLock),
        MetaLeft => Key::Named(NamedKey::Super),
        MetaRight => Key::Named(NamedKey::Super),
        Function => Key::Named(NamedKey::Fn),
        SysRq => Key::Named(NamedKey::PrintScreen),
        Break => Key::Named(NamedKey::Pause),
        MoveHome => Key::Named(NamedKey::Home),
        MoveEnd => Key::Named(NamedKey::End),
        Insert => Key::Named(NamedKey::Insert),
        Forward => Key::Named(NamedKey::BrowserForward),
        MediaPlay => Key::Named(NamedKey::MediaPlay),
        MediaPause => Key::Named(NamedKey::MediaPause),
        MediaClose => Key::Named(NamedKey::MediaClose),
        MediaEject => Key::Named(NamedKey::Eject),
        MediaRecord => Key::Named(NamedKey::MediaRecord),
        F1 => Key::Named(NamedKey::F1),
        F2 => Key::Named(NamedKey::F2),
        F3 => Key::Named(NamedKey::F3),
        F4 => Key::Named(NamedKey::F4),
        F5 => Key::Named(NamedKey::F5),
        F6 => Key::Named(NamedKey::F6),
        F7 => Key::Named(NamedKey::F7),
        F8 => Key::Named(NamedKey::F8),
        F9 => Key::Named(NamedKey::F9),
        F10 => Key::Named(NamedKey::F10),
        F11 => Key::Named(NamedKey::F11),
        F12 => Key::Named(NamedKey::F12),
        NumLock => Key::Named(NamedKey::NumLock),
        Numpad0 => Key::Character("0".into()),
        Numpad1 => Key::Character("1".into()),
        Numpad2 => Key::Character("2".into()),
        Numpad3 => Key::Character("3".into()),
        Numpad4 => Key::Character("4".into()),
        Numpad5 => Key::Character("5".into()),
        Numpad6 => Key::Character("6".into()),
        Numpad7 => Key::Character("7".into()),
        Numpad8 => Key::Character("8".into()),
        Numpad9 => Key::Character("9".into()),
        NumpadDivide => Key::Character("/".into()),
        NumpadMultiply => Key::Character("*".into()),
        NumpadSubtract => Key::Character("-".into()),
        NumpadAdd => Key::Character("+".into()),
        NumpadDot => Key::Character(".".into()),
        NumpadComma => Key::Character(",".into()),
        NumpadEnter => Key::Named(NamedKey::Enter),
        NumpadEquals => Key::Character("=".into()),
        NumpadLeftParen => Key::Character("(".into()),
        NumpadRightParen => Key::Character(")".into()),

        VolumeMute => Key::Named(NamedKey::AudioVolumeMute),
        Info => Key::Named(NamedKey::Info),
        ChannelUp => Key::Named(NamedKey::ChannelUp),
        ChannelDown => Key::Named(NamedKey::ChannelDown),
        ZoomIn => Key::Named(NamedKey::ZoomIn),
        ZoomOut => Key::Named(NamedKey::ZoomOut),
        TV => Key::Named(NamedKey::TV),
        Calendar => Key::Named(NamedKey::LaunchCalendar),
        ZenkakuHankaku => Key::Named(NamedKey::ZenkakuHankaku),
        Muhenkan => Key::Named(NamedKey::NonConvert),
        Henkan => Key::Named(NamedKey::Convert),
        KatakanaHiragana => Key::Named(NamedKey::HiraganaKatakana),
        BrightnessDown => Key::Named(NamedKey::BrightnessDown),
        BrightnessUp => Key::Named(NamedKey::BrightnessUp),
        Sleep => Key::Named(NamedKey::Standby),
        Wakeup => Key::Named(NamedKey::WakeUp),
        Help => Key::Named(NamedKey::Help),
        Cut => Key::Named(NamedKey::Cut),
        Copy => Key::Named(NamedKey::Copy),
        Paste => Key::Named(NamedKey::Paste),
        Refresh => Key::Named(NamedKey::BrowserRefresh),

        Unknown | Menu | Yen | Ro | _ => Key::Unidentified(native),
    }
}

pub fn to_location(keycode: Keycode) -> KeyLocation {
    use openharmony_ability::xcomponent::KeyCode::*;

    match keycode {
        AltLeft => KeyLocation::Left,
        AltRight => KeyLocation::Right,
        ShiftLeft => KeyLocation::Left,
        ShiftRight => KeyLocation::Right,

        CtrlLeft => KeyLocation::Left,
        CtrlRight => KeyLocation::Right,
        MetaLeft => KeyLocation::Left,
        MetaRight => KeyLocation::Right,

        NumLock => KeyLocation::Numpad,
        Numpad0 => KeyLocation::Numpad,
        Numpad1 => KeyLocation::Numpad,
        Numpad2 => KeyLocation::Numpad,
        Numpad3 => KeyLocation::Numpad,
        Numpad4 => KeyLocation::Numpad,
        Numpad5 => KeyLocation::Numpad,
        Numpad6 => KeyLocation::Numpad,
        Numpad7 => KeyLocation::Numpad,
        Numpad8 => KeyLocation::Numpad,
        Numpad9 => KeyLocation::Numpad,
        NumpadDivide => KeyLocation::Numpad,
        NumpadMultiply => KeyLocation::Numpad,
        NumpadSubtract => KeyLocation::Numpad,
        NumpadAdd => KeyLocation::Numpad,
        NumpadDot => KeyLocation::Numpad,
        NumpadComma => KeyLocation::Numpad,
        NumpadEnter => KeyLocation::Numpad,
        NumpadEquals => KeyLocation::Numpad,
        NumpadLeftParen => KeyLocation::Numpad,
        NumpadRightParen => KeyLocation::Numpad,

        _ => KeyLocation::Standard,
    }
}

pub fn printable_key_pair(keycode: Keycode) -> Option<(char, char)> {
    use openharmony_ability::xcomponent::KeyCode::*;

    Some(match keycode {
        Key0 => ('0', ')'),
        Key1 => ('1', '!'),
        Key2 => ('2', '@'),
        Key3 => ('3', '#'),
        Key4 => ('4', '$'),
        Key5 => ('5', '%'),
        Key6 => ('6', '^'),
        Key7 => ('7', '&'),
        Key8 => ('8', '*'),
        Key9 => ('9', '('),
        Minus => ('-', '_'),
        Equals => ('=', '+'),
        LeftBracket => ('[', '{'),
        RightBracket => (']', '}'),
        Backslash => ('\\', '|'),
        Semicolon => (';', ':'),
        Apostrophe => ('\'', '"'),
        Comma => (',', '<'),
        Period => ('.', '>'),
        Slash => ('/', '?'),
        Grave => ('`', '~'),
        _ => return None,
    })
}

pub fn keypad_navigation(keycode: Keycode, num_lock: bool, shift: bool) -> Option<NamedKey> {
    use openharmony_ability::xcomponent::KeyCode::*;

    if num_lock && !shift {
        return None;
    }
    Some(match keycode {
        Numpad0 => NamedKey::Insert,
        Numpad1 => NamedKey::End,
        Numpad2 => NamedKey::ArrowDown,
        Numpad3 => NamedKey::PageDown,
        Numpad4 => NamedKey::ArrowLeft,
        Numpad5 => NamedKey::Clear,
        Numpad6 => NamedKey::ArrowRight,
        Numpad7 => NamedKey::Home,
        Numpad8 => NamedKey::ArrowUp,
        Numpad9 => NamedKey::PageUp,
        NumpadDot => NamedKey::Delete,
        _ => return None,
    })
}

/// Resolves `KeyEvent::logical_key` from the OHOS keycode, optional system `unicode`, and active
/// modifier / lock state.
///
/// OpenHarmony ArkUI frequently reports `unicode == 0` or an unshifted ASCII character even while
/// `Shift` or `CapsLock` is active. Normalize ASCII letters and known US shifted punctuation pairs
/// without altering non-US layout characters reported via `unicode`.
pub fn resolve_logical_key(
    keycode: Keycode,
    unicode: Option<char>,
    shift: bool,
    caps_lock: bool,
    num_lock: bool,
) -> Key {
    if let Some(nav) = keypad_navigation(keycode, num_lock, shift) {
        return Key::Named(nav);
    }

    if let Some(ch) = unicode.filter(|ch| !ch.is_control()) {
        let normalized = if ch.is_ascii_alphabetic() {
            if shift ^ caps_lock {
                ch.to_ascii_uppercase()
            } else {
                ch.to_ascii_lowercase()
            }
        } else if let Some((plain, shifted)) =
            printable_key_pair(keycode).filter(|&(plain, shifted)| ch == plain || ch == shifted)
        {
            if shift {
                shifted
            } else {
                plain
            }
        } else {
            ch
        };
        let mut buf = [0u8; 4];
        return Key::Character(SmolStr::new(normalized.encode_utf8(&mut buf)));
    }

    if let Some((plain, shifted)) = printable_key_pair(keycode) {
        let ch = if shift { shifted } else { plain };
        let mut buf = [0u8; 4];
        return Key::Character(SmolStr::new(ch.encode_utf8(&mut buf)));
    }

    let base = to_logical(keycode);
    if let Key::Character(ref s) = base {
        let mut chars = s.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            if ch.is_ascii_alphabetic() {
                let ch = if shift ^ caps_lock {
                    ch.to_ascii_uppercase()
                } else {
                    ch.to_ascii_lowercase()
                };
                let mut buf = [0u8; 4];
                return Key::Character(SmolStr::new(ch.encode_utf8(&mut buf)));
            }
        }
    }
    base
}

/// Resolves `KeyEvent::text` from the resolved `logical_key`, press state, and active modifiers.
pub fn resolve_key_text(
    logical_key: &Key,
    state: ElementState,
    modifiers: ModifiersState,
    unicode: Option<char>,
) -> Option<SmolStr> {
    if !state.is_pressed() {
        return None;
    }
    if modifiers.control_key() || modifiers.super_key() {
        return None;
    }
    if modifiers.alt_key() && !unicode.is_some_and(|ch| !ch.is_ascii() && !ch.is_control()) {
        return None;
    }
    match logical_key {
        Key::Character(text) => Some(text.clone()),
        Key::Named(NamedKey::Space) => Some(SmolStr::new(" ")),
        Key::Named(NamedKey::Enter) => Some(SmolStr::new("\r")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unidentified_physical_keys_use_the_ohos_native_code() {
        assert_eq!(
            to_physical_key(Keycode::Fn),
            PhysicalKey::Unidentified(NativeKeyCode::Ohos(Keycode::Fn.into()))
        );
    }

    #[test]
    fn resolves_shifted_and_capslock_characters() {
        assert_eq!(
            resolve_logical_key(Keycode::A, None, false, false, true),
            Key::Character("a".into())
        );
        assert_eq!(
            resolve_logical_key(Keycode::A, Some('a'), true, false, true),
            Key::Character("A".into())
        );
        assert_eq!(
            resolve_logical_key(Keycode::A, Some('a'), false, true, true),
            Key::Character("A".into())
        );
        assert_eq!(
            resolve_logical_key(Keycode::A, Some('A'), true, true, true),
            Key::Character("a".into())
        );
        assert_eq!(
            resolve_logical_key(Keycode::Key9, None, true, false, true),
            Key::Character("(".into())
        );
        assert_eq!(
            resolve_logical_key(Keycode::Key9, Some('9'), true, false, true),
            Key::Character("(".into())
        );
        assert_eq!(
            resolve_logical_key(Keycode::LeftBracket, Some('['), true, false, true),
            Key::Character("{".into())
        );
        assert_eq!(
            resolve_logical_key(Keycode::Apostrophe, None, true, false, true),
            Key::Character("\"".into())
        );
        // Preserve non-US characters provided by the system unicode field.
        assert_eq!(
            resolve_logical_key(Keycode::Semicolon, Some('ö'), false, false, true),
            Key::Character("ö".into())
        );
    }

    #[test]
    fn resolves_keypad_navigation_and_shortcut_text() {
        assert_eq!(
            resolve_logical_key(Keycode::Numpad4, Some('4'), false, false, false),
            Key::Named(NamedKey::ArrowLeft)
        );
        assert_eq!(
            resolve_logical_key(Keycode::Numpad4, Some('4'), true, false, true),
            Key::Named(NamedKey::ArrowLeft)
        );
        assert_eq!(
            resolve_logical_key(Keycode::Numpad4, Some('4'), false, false, true),
            Key::Character("4".into())
        );

        let key = Key::Character("c".into());
        assert_eq!(
            resolve_key_text(&key, ElementState::Pressed, ModifiersState::CONTROL, Some('c')),
            None
        );
        assert_eq!(
            resolve_key_text(&key, ElementState::Pressed, ModifiersState::SHIFT, Some('C')),
            Some(SmolStr::new("c"))
        );
        assert_eq!(
            resolve_key_text(
                &Key::Character("€".into()),
                ElementState::Pressed,
                ModifiersState::ALT,
                Some('€'),
            ),
            Some(SmolStr::new("€"))
        );
        assert_eq!(
            resolve_key_text(
                &Key::Named(NamedKey::Enter),
                ElementState::Pressed,
                ModifiersState::empty(),
                None,
            ),
            Some(SmolStr::new("\r"))
        );
        assert_eq!(
            resolve_key_text(
                &Key::Named(NamedKey::Enter),
                ElementState::Released,
                ModifiersState::empty(),
                None,
            ),
            None
        );
        assert_eq!(
            resolve_key_text(
                &Key::Named(NamedKey::Enter),
                ElementState::Pressed,
                ModifiersState::CONTROL,
                None,
            ),
            None
        );
    }
}
