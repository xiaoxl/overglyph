//! 命令面板：打几个字，找到菜单里的任何一条命令。

use std::rc::Rc;

use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::{ActiveTheme as _, GlobalState, Icon, IconName, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Msg, t};

use crate::actions::{ShowCommands, keys_of};

/// 一条命令。
struct Entry {
    label: SharedString,
    /// 界面是中文时，打英文也找得到。
    english: String,
    keys: Option<SharedString>,
    checked: bool,
    action: Box<dyn Action>,
}

/// `overglyph::SplitRight` 写成 `split right`。
fn words(name: &str) -> String {
    let name = name.rsplit("::").next().unwrap_or(name);
    let mut out = String::new();
    for letter in name.chars() {
        if letter.is_uppercase() && !out.is_empty() {
            out.push(' ');
        }
        out.extend(letter.to_lowercase());
    }
    out
}

/// 菜单里能点的，按菜单分组。菜单里有的这里就有，不用另外列一遍。
fn groups(cx: &App) -> Vec<(SharedString, Vec<Entry>)> {
    fn add(items: &[OwnedMenuItem], before: &str, out: &mut Vec<Entry>, cx: &App) {
        for item in items {
            match item {
                OwnedMenuItem::Submenu(menu) if !menu.disabled => {
                    add(&menu.items, &format!("{before}{}：", menu.name), out, cx);
                }
                OwnedMenuItem::Action { name, action, checked, disabled: false, .. }
                    if !action.partial_eq(&ShowCommands) =>
                {
                    out.push(Entry {
                        label: format!("{before}{}", name.trim_end_matches('…')).into(),
                        english: words(action.name()),
                        keys: keys_of(action.as_ref(), cx),
                        checked: *checked,
                        action: action.boxed_clone(),
                    });
                }
                _ => {}
            }
        }
    }
    let menus = GlobalState::global(cx).app_menus();
    let group = |menu: &OwnedMenu| {
        let mut entries = vec![];
        add(&menu.items, "", &mut entries, cx);
        (menu.name.clone(), entries)
    };
    menus.iter().map(group).collect()
}

fn item(entry: &Entry) -> CommandItem {
    let (label, keys, checked) = (entry.label.clone(), entry.keys.clone(), entry.checked);
    CommandItem::new().label(label.clone()).keywords([entry.english.clone()]).child(move |_, cx| {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .w_full()
            .gap_2()
            .child(div().flex_1().min_w_0().truncate().child(label.clone()))
            .when(checked, |row| row.child(Icon::new(IconName::Check).small()))
            .children(keys.clone().map(|keys| div().flex_none().text_xs().text_color(muted).child(keys)))
    })
}

/// 打开命令面板。选了一条就关上，交给原来有焦点的地方去做。
pub fn open(window: &mut Window, cx: &mut App) -> (DialogId, Entity<CommandState>) {
    let state = cx.new(|cx| CommandState::new(window, cx));
    let groups = Rc::new(groups(cx));
    let shown = state.clone();
    let id = window.open_dialog(cx, move |dialog, _, _| {
        let run = groups.clone();
        let sections = groups
            .iter()
            .map(|(name, entries)| CommandGroup::new().label(name.clone()).items(entries.iter().map(item)));
        let list = sections.fold(Command::new(&shown), Command::group);
        let list = list
            .bordered(false)
            .placeholder(t(Msg::PaletteHint))
            .empty(|_, _, _| div().p_4().text_sm().child(t(Msg::PaletteNone)))
            .max_h(rems(24.))
            .on_confirm(move |at, window, cx| {
                let Some(entry) = run.get(at.section).and_then(|(_, entries)| entries.get(at.row)) else { return };
                let action = entry.action.boxed_clone();
                // 关上以后焦点回到原处，“撤销”这类才知道是对谁做的
                window.close_dialog(cx);
                window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
            });
        dialog.w(px(560.)).margin_top(px(72.)).p_0().close_button(false).child(list)
    });
    state.update(cx, |state, cx| state.focus(window, cx));
    (id, state)
}

#[cfg(test)]
mod tests {
    use super::words;

    #[test]
    fn action_names_become_words() {
        assert_eq!(words("overglyph::SplitRight"), "split right");
        assert_eq!(words("Build"), "build");
    }
}
