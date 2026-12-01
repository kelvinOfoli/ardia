use indexmap::IndexMap;

use crate::shortcuts::{Key, Modifiers, Shortcut, ShortcutMap};

pub const SWITCHER_FORWARD: &str = "tabSwitcher:forward";
pub const SWITCHER_BACKWARD: &str = "tabSwitcher:backward";

/// The modifiers a person keeps down while the Tab Switcher they opened with the
/// forward (or backward) binding is open: that binding's ⌃, ⌥ and ⌘, or ⇧ when it
/// uses none of them. Letting go of all of them picks the tab. The old Swift app's
/// `heldModifiers` did the same.
pub fn switcher_hold(map: &ShortcutMap, backward: bool) -> Modifiers {
    let id = if backward {
        SWITCHER_BACKWARD
    } else {
        SWITCHER_FORWARD
    };
    let mut hold = Modifiers::NONE;
    for shortcut in map.bindings(id) {
        let m = shortcut.modifiers;
        hold.control |= m.control;
        hold.option |= m.option;
        hold.command |= m.command;
    }
    hold.shift = !(hold.control || hold.option || hold.command);
    hold
}

/// Whether any key of `hold` is still among the modifiers `down`.
pub fn hold_is_down(hold: Modifiers, down: Modifiers) -> bool {
    (hold.control && down.control)
        || (hold.option && down.option)
        || (hold.command && down.command)
        || (hold.shift && down.shift)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CtrlTabKeys {
    Switcher,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CtrlTabCombos {
    pub forward: Shortcut,
    pub backward: Shortcut,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CtrlTabCustomTarget {
    Combo(Shortcut),
    Command(&'static str),
}

fn tab_with_one_modifier(shortcut: &Shortcut) -> bool {
    let m = shortcut.modifiers;
    let held = [m.control, m.option, m.shift, m.command, m.function]
        .into_iter()
        .filter(|on| *on)
        .count();
    shortcut.key == Key::Tab && held == 1 && !m.shift
}

pub fn ctrl_tab_combos(map: &ShortcutMap) -> Option<CtrlTabCombos> {
    let forward = *map
        .defaults(SWITCHER_FORWARD)
        .iter()
        .find(|k| tab_with_one_modifier(k))?;
    let mut backward = forward;
    backward.modifiers.shift = true;
    Some(CtrlTabCombos { forward, backward })
}

fn held_only_by(map: &ShortcutMap, combo: &Shortcut, id: &str) -> bool {
    map.bindings(id).contains(combo) && map.holders(combo).iter().all(|holder| holder == id)
}

pub fn ctrl_tab_keys(map: &ShortcutMap) -> CtrlTabKeys {
    match ctrl_tab_combos(map) {
        Some(combos)
            if held_only_by(map, &combos.forward, SWITCHER_FORWARD)
                && held_only_by(map, &combos.backward, SWITCHER_BACKWARD) =>
        {
            CtrlTabKeys::Switcher
        }
        _ => CtrlTabKeys::Custom,
    }
}

pub fn ctrl_tab_custom_target(map: &ShortcutMap) -> Option<CtrlTabCustomTarget> {
    let combos = ctrl_tab_combos(map)?;
    let forward_held = held_only_by(map, &combos.forward, SWITCHER_FORWARD);
    let (combo, command) = if forward_held {
        (combos.backward, SWITCHER_BACKWARD)
    } else {
        (combos.forward, SWITCHER_FORWARD)
    };
    Some(if map.holders(&combo).is_empty() {
        CtrlTabCustomTarget::Command(command)
    } else {
        CtrlTabCustomTarget::Combo(combo)
    })
}

pub fn ctrl_tab_overrides(
    overrides: &IndexMap<String, Vec<String>>,
    combos: CtrlTabCombos,
    map: &ShortcutMap,
) -> IndexMap<String, Vec<String>> {
    let taken = [combos.forward, combos.backward];
    let mut next = IndexMap::new();
    for (id, keys) in overrides {
        let takes_ctrl_tab = keys
            .first()
            .filter(|key| !key.is_empty())
            .and_then(|_| Shortcut::from_stored(keys))
            .is_some_and(|stored| taken.contains(&stored));
        if takes_ctrl_tab || id == SWITCHER_FORWARD || id == SWITCHER_BACKWARD {
            continue;
        }
        next.insert(id.clone(), keys.clone());
    }
    for (id, combo) in [
        (SWITCHER_FORWARD, combos.forward),
        (SWITCHER_BACKWARD, combos.backward),
    ] {
        if !map.defaults(id).contains(&combo) {
            next.insert(id.to_owned(), combo.to_stored());
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::{Modifiers, Platform, default_sources, set_override};

    fn map_with(overrides: &IndexMap<String, Vec<String>>) -> ShortcutMap {
        ShortcutMap::resolve(&default_sources(Platform::Mac, &[]), overrides)
    }

    fn ctrl(shift: bool) -> Shortcut {
        Shortcut::new(
            Key::Tab,
            Modifiers {
                control: true,
                shift,
                ..Modifiers::NONE
            },
        )
    }

    #[test]
    fn ctrl_tab_is_the_switchers_until_something_else_takes_it() {
        let none = IndexMap::new();
        let map = map_with(&none);
        assert_eq!(
            ctrl_tab_combos(&map),
            Some(CtrlTabCombos {
                forward: ctrl(false),
                backward: ctrl(true)
            })
        );
        assert_eq!(ctrl_tab_keys(&map), CtrlTabKeys::Switcher);

        let mut stepping = IndexMap::new();
        set_override(&mut stepping, "nextTab", Some(&ctrl(false)));
        let map = map_with(&stepping);
        assert_eq!(ctrl_tab_keys(&map), CtrlTabKeys::Custom);
        assert_eq!(
            ctrl_tab_custom_target(&map),
            Some(CtrlTabCustomTarget::Combo(ctrl(false)))
        );
        let restored = ctrl_tab_overrides(&stepping, ctrl_tab_combos(&map).unwrap(), &map);
        assert!(restored.is_empty(), "{restored:?}");
        assert_eq!(ctrl_tab_keys(&map_with(&restored)), CtrlTabKeys::Switcher);

        let mut moved = IndexMap::new();
        set_override(
            &mut moved,
            SWITCHER_BACKWARD,
            Some(&Shortcut::new(Key::Char('j'), Modifiers::COMMAND)),
        );
        let map = map_with(&moved);
        assert_eq!(ctrl_tab_keys(&map), CtrlTabKeys::Custom);
        assert_eq!(
            ctrl_tab_custom_target(&map),
            Some(CtrlTabCustomTarget::Command(SWITCHER_BACKWARD))
        );
        let restored = ctrl_tab_overrides(&moved, ctrl_tab_combos(&map).unwrap(), &map);
        assert_eq!(ctrl_tab_keys(&map_with(&restored)), CtrlTabKeys::Switcher);
    }

    fn only(pick: impl FnOnce(&mut Modifiers)) -> Modifiers {
        let mut m = Modifiers::NONE;
        pick(&mut m);
        m
    }

    fn bound(id: &str, key: Key, modifiers: Modifiers) -> IndexMap<String, Vec<String>> {
        let mut overrides = IndexMap::new();
        set_override(&mut overrides, id, Some(&Shortcut::new(key, modifiers)));
        overrides
    }

    #[test]
    fn the_switcher_is_held_by_the_modifiers_of_the_binding_that_opened_it() {
        let defaults = map_with(&IndexMap::new());
        let control = only(|m| m.control = true);
        assert_eq!(switcher_hold(&defaults, false), control);
        assert_eq!(
            switcher_hold(&defaults, true),
            control,
            "⇧ only turns it round"
        );

        let option = only(|m| m.option = true);
        let mut overrides = bound(SWITCHER_FORWARD, Key::Char('›'), option);
        overrides.extend(bound(
            SWITCHER_BACKWARD,
            Key::Char('‹'),
            Modifiers {
                shift: true,
                ..option
            },
        ));
        let map = map_with(&overrides);
        assert_eq!(switcher_hold(&map, false), option);
        assert_eq!(switcher_hold(&map, true), option);

        let moved = map_with(&bound(SWITCHER_FORWARD, Key::Char('›'), option));
        assert_eq!(switcher_hold(&moved, false), option);
        assert_eq!(
            switcher_hold(&moved, true),
            control,
            "backward keeps its own ⌃⇧⇥"
        );
    }

    #[test]
    fn a_switcher_without_a_held_modifier_is_held_by_shift() {
        let shift = only(|m| m.shift = true);
        let map = map_with(&bound(SWITCHER_FORWARD, Key::Char('j'), Modifiers::NONE));
        assert_eq!(switcher_hold(&map, false), shift);
    }

    #[test]
    fn the_hold_is_down_while_any_of_its_modifiers_is() {
        let option = only(|m| m.option = true);
        let shift = only(|m| m.shift = true);
        assert!(hold_is_down(option, option));
        assert!(hold_is_down(
            option,
            Modifiers {
                shift: true,
                ..option
            }
        ));
        assert!(!hold_is_down(option, Modifiers::COMMAND));
        assert!(!hold_is_down(option, shift));
        assert!(!hold_is_down(option, Modifiers::NONE));
        assert!(hold_is_down(shift, shift));
        assert!(!hold_is_down(shift, option));
    }
}
