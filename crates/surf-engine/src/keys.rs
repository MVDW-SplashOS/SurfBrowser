//! GDK keyboard/mouse state -> CEF event fields.
//!
//! CEF wants Windows virtual key codes. This follows Chromium's
//! KeyboardCodeFromXKeysym for the keys a browser needs; letters, digits and
//! punctuation come from the layout's unshifted keysym.

use gtk::gdk;
use gtk::glib::translate::IntoGlib;

// cef_event_flags_t
pub const EVENTFLAG_CAPS_LOCK_ON: u32 = 1 << 0;
pub const EVENTFLAG_SHIFT_DOWN: u32 = 1 << 1;
pub const EVENTFLAG_CONTROL_DOWN: u32 = 1 << 2;
pub const EVENTFLAG_ALT_DOWN: u32 = 1 << 3;
pub const EVENTFLAG_LEFT_MOUSE_BUTTON: u32 = 1 << 4;
pub const EVENTFLAG_MIDDLE_MOUSE_BUTTON: u32 = 1 << 5;
pub const EVENTFLAG_RIGHT_MOUSE_BUTTON: u32 = 1 << 6;
pub const EVENTFLAG_COMMAND_DOWN: u32 = 1 << 7;

pub fn modifiers(state: gdk::ModifierType) -> u32 {
    let mut flags = 0;
    let map = [
        (gdk::ModifierType::SHIFT_MASK, EVENTFLAG_SHIFT_DOWN),
        (gdk::ModifierType::CONTROL_MASK, EVENTFLAG_CONTROL_DOWN),
        (gdk::ModifierType::ALT_MASK, EVENTFLAG_ALT_DOWN),
        (gdk::ModifierType::SUPER_MASK, EVENTFLAG_COMMAND_DOWN),
        (gdk::ModifierType::LOCK_MASK, EVENTFLAG_CAPS_LOCK_ON),
        (gdk::ModifierType::BUTTON1_MASK, EVENTFLAG_LEFT_MOUSE_BUTTON),
        (gdk::ModifierType::BUTTON2_MASK, EVENTFLAG_MIDDLE_MOUSE_BUTTON),
        (gdk::ModifierType::BUTTON3_MASK, EVENTFLAG_RIGHT_MOUSE_BUTTON),
    ];
    for (mask, flag) in map {
        if state.contains(mask) {
            flags |= flag;
        }
    }
    flags
}

/// Windows VK code for an (unshifted) X keysym.
pub fn windows_key_code(keysym: u32) -> i32 {
    match keysym {
        0x61..=0x7a => (keysym - 0x20) as i32,              // a-z -> VK_A..VK_Z
        0x41..=0x5a | 0x30..=0x39 => keysym as i32,         // A-Z, 0-9
        0x20 => 0x20,                                       // space
        0x3b | 0x3a => 0xBA,                                // ; :  VK_OEM_1
        0x3d | 0x2b => 0xBB,                                // = +  VK_OEM_PLUS
        0x2c | 0x3c => 0xBC,                                // , <  VK_OEM_COMMA
        0x2d | 0x5f => 0xBD,                                // - _  VK_OEM_MINUS
        0x2e | 0x3e => 0xBE,                                // . >  VK_OEM_PERIOD
        0x2f | 0x3f => 0xBF,                                // / ?  VK_OEM_2
        0x60 | 0x7e => 0xC0,                                // ` ~  VK_OEM_3
        0x5b | 0x7b => 0xDB,                                // [ {  VK_OEM_4
        0x5c | 0x7c => 0xDC,                                // \ |  VK_OEM_5
        0x5d | 0x7d => 0xDD,                                // ] }  VK_OEM_6
        0x27 | 0x22 => 0xDE,                                // ' "  VK_OEM_7
        0xff08 => 0x08,                                     // BackSpace
        0xff09 | 0xfe20 => 0x09,                            // Tab, ISO_Left_Tab
        0xff0d | 0xff8d => 0x0D,                            // Return, KP_Enter
        0xff13 => 0x13,                                     // Pause
        0xff14 => 0x91,                                     // Scroll_Lock
        0xff1b => 0x1B,                                     // Escape
        0xff50 | 0xff95 => 0x24,                            // Home
        0xff51 | 0xff96 => 0x25,                            // Left
        0xff52 | 0xff97 => 0x26,                            // Up
        0xff53 | 0xff98 => 0x27,                            // Right
        0xff54 | 0xff99 => 0x28,                            // Down
        0xff55 | 0xff9a => 0x21,                            // Page_Up
        0xff56 | 0xff9b => 0x22,                            // Page_Down
        0xff57 | 0xff9c => 0x23,                            // End
        0xff61 => 0x2C,                                     // Print
        0xff63 | 0xff9e => 0x2D,                            // Insert
        0xffff | 0xff9f => 0x2E,                            // Delete
        0xff67 => 0x5D,                                     // Menu -> VK_APPS
        0xff7f => 0x90,                                     // Num_Lock
        0xffb0..=0xffb9 => (0x60 + keysym - 0xffb0) as i32, // KP_0..KP_9
        0xffaa => 0x6A,                                     // KP_Multiply
        0xffab => 0x6B,                                     // KP_Add
        0xffad => 0x6D,                                     // KP_Subtract
        0xffae => 0x6E,                                     // KP_Decimal
        0xffaf => 0x6F,                                     // KP_Divide
        0xffbe..=0xffd5 => (0x70 + keysym - 0xffbe) as i32, // F1..F24
        0xffe1 | 0xffe2 => 0x10,                            // Shift
        0xffe3 | 0xffe4 => 0x11,                            // Control
        0xffe5 => 0x14,                                     // Caps_Lock
        0xffe9 | 0xffea | 0xfe03 => 0x12,                   // Alt, ISO_Level3_Shift
        0xffeb => 0x5B,                                     // Super_L -> VK_LWIN
        0xffec => 0x5C,                                     // Super_R -> VK_RWIN
        _ => 0,
    }
}

/// The character a key press types, as CEF's UTF-16 unit (0 = none).
pub fn character(keyval: gdk::Key) -> u16 {
    match keyval.into_glib() {
        0xff0d | 0xff8d => return 0x0D, // Return
        0xff09 => return 0x09,          // Tab
        0xff08 => return 0x08,          // BackSpace
        0xff1b => return 0x1B,          // Escape
        _ => {}
    }
    match keyval.to_unicode() {
        Some(c) if (c as u32) <= 0xFFFF && !c.is_control() => c as u16,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_codes() {
        // (keysym, VK_*), in the order of the table
        let all = "a41 A41 737 20 ;BA :BA =BB ,BC -BD .BE /BF `C0 [DB \\DC ]DD 'DE";
        for word in all.replace(" 20", "").split(' ') {
            let mut chars = word.chars();
            let c = chars.next().unwrap();
            assert_eq!(windows_key_code(c as u32), i32::from_str_radix(chars.as_str(), 16).unwrap(), "{word}");
        }
        assert_eq!(windows_key_code(0x20), 0x20);
        for (sym, code) in [
            (0xff08, 0x08),
            (0xff09, 0x09),
            (0xff0d, 0x0D),
            (0xff13, 0x13),
            (0xff14, 0x91),
            (0xff1b, 0x1B),
            (0xff50, 0x24),
            (0xff51, 0x25),
            (0xff52, 0x26),
            (0xff53, 0x27),
            (0xff54, 0x28),
            (0xff55, 0x21),
            (0xff56, 0x22),
            (0xff57, 0x23),
            (0xff61, 0x2C),
            (0xff63, 0x2D),
            (0xffff, 0x2E),
            (0xff67, 0x5D),
            (0xff7f, 0x90),
            (0xffb0, 0x60),
            (0xffb9, 0x69),
            (0xffaa, 0x6A),
            (0xffab, 0x6B),
            (0xffad, 0x6D),
            (0xffae, 0x6E),
            (0xffaf, 0x6F),
            (0xffbe, 0x70),
            (0xffe1, 0x10),
            (0xffe3, 0x11),
            (0xffe5, 0x14),
            (0xffe9, 0x12),
            (0xffeb, 0x5B),
            (0xffec, 0x5C),
            (0xfe50, 0),
        ] {
            assert_eq!(windows_key_code(sym), code, "{sym:#x}");
        }
    }

    #[test]
    fn typed_characters() {
        use gdk::Key;
        let all = [Key::Return, Key::Tab, Key::BackSpace, Key::Escape, Key::a, Key::eacute, Key::F1, Key::Delete];
        assert_eq!(all.map(character), [0x0D, 0x09, 0x08, 0x1B, 0x61, 0xe9, 0, 0]);
    }
}
