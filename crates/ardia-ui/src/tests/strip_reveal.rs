use ardia_state::model::TabLayout;
use ardia_state::{Action, GroupId, GroupPatch, TabId};
use gpui::{Bounds, Pixels, TestAppContext};

use super::support::Browser;
use crate::sidebar::motion_clock;

const FRAME: std::time::Duration = std::time::Duration::from_micros(8_333);

fn key(prefix: &str, id: &str) -> &'static str {
    Box::leak(format!("{prefix}:{id}").into_boxed_str())
}

fn settle(browser: &Browser, cx: &mut TestAppContext) {
    if !motion_clock::stepped() {
        motion_clock::step_by_hand();
    }
    for _ in 0..60 {
        motion_clock::advance(FRAME);
        browser.redraw(cx);
    }
}

fn fold(browser: &Browser, cx: &mut TestAppContext, group: &GroupId, collapsed: bool) {
    browser.act(
        cx,
        Action::UpdateGroup {
            group: group.clone(),
            patch: GroupPatch {
                collapsed: Some(collapsed),
                ..GroupPatch::default()
            },
        },
    );
    settle(browser, cx);
}

fn right(b: Bounds<Pixels>) -> f32 {
    f32::from(b.origin.x) + f32::from(b.size.width)
}

fn in_view(browser: &Browser, cx: &mut TestAppContext, tab: &TabId) -> Result<(), String> {
    let chip = browser
        .bounds(cx, key("strip-tab", tab.as_str()))
        .ok_or("the selected tab is drawn")?;
    let clip = browser
        .bounds(cx, "tab-strip-clip")
        .ok_or("the strip is drawn")?;
    let end = browser
        .bounds(cx, "strip-new-tab")
        .map(|b| f32::from(b.origin.x))
        .filter(|x| *x < right(clip))
        .unwrap_or(right(clip));
    let (left, right_edge) = (f32::from(chip.origin.x), right(chip));
    if left + 0.5 < f32::from(clip.origin.x) || right_edge > end + 0.5 {
        return Err(format!(
            "the selected tab spans {left}..{right_edge}, the strip shows {}..{end}",
            f32::from(clip.origin.x)
        ));
    }
    Ok(())
}

fn crowded(cx: &mut TestAppContext, nested: bool) -> (Browser, Vec<TabId>, GroupId) {
    let browser = Browser::open(cx);
    browser.act(
        cx,
        Action::SetTabLayout {
            window: Some(browser.window.clone()),
            layout: TabLayout::Top,
        },
    );
    let tabs: Vec<TabId> = (0..40)
        .map(|i| browser.new_tab(cx, &format!("https://crowd{i}.test/")))
        .collect();
    browser.act(
        cx,
        Action::GroupTabs {
            tabs: tabs[..8].to_vec(),
            name: "Work".into(),
            pinned: false,
        },
    );
    let work = browser
        .state()
        .groups
        .values()
        .find(|g| g.name == "Work")
        .map(|g| g.id.clone())
        .expect("the group");
    if nested {
        browser.act(
            cx,
            Action::GroupTabs {
                tabs: tabs[2..5].to_vec(),
                name: "Inner".into(),
                pinned: false,
            },
        );
    }
    fold(&browser, cx, &work, true);
    browser.act(
        cx,
        Action::ActivateTab {
            tab: tabs[39].clone(),
        },
    );
    settle(&browser, cx);
    (browser, tabs, work)
}

#[gpui::test]
fn opening_and_closing_a_group_keeps_the_selected_tab_in_view_on_a_crowded_top_strip(
    cx: &mut TestAppContext,
) {
    for nested in [false, true] {
        let (browser, tabs, work) = crowded(cx, nested);
        let active = &tabs[39];
        in_view(&browser, cx, active).unwrap_or_else(|e| panic!("nested={nested} before: {e}"));
        fold(&browser, cx, &work, false);
        in_view(&browser, cx, active)
            .unwrap_or_else(|e| panic!("nested={nested} after the group opens: {e}"));
        fold(&browser, cx, &work, true);
        in_view(&browser, cx, active)
            .unwrap_or_else(|e| panic!("nested={nested} after the group closes: {e}"));
    }
}

#[gpui::test]
fn opening_a_wide_group_reveals_the_selected_member_not_the_group_start(cx: &mut TestAppContext) {
    let browser = Browser::open(cx);
    browser.act(
        cx,
        Action::SetTabLayout {
            window: Some(browser.window.clone()),
            layout: TabLayout::Top,
        },
    );
    let tabs: Vec<TabId> = (0..40)
        .map(|i| browser.new_tab(cx, &format!("https://wide{i}.test/")))
        .collect();
    browser.act(
        cx,
        Action::GroupTabs {
            tabs: tabs[10..34].to_vec(),
            name: "Wide".into(),
            pinned: false,
        },
    );
    let wide = browser
        .state()
        .groups
        .values()
        .find(|g| g.name == "Wide")
        .map(|g| g.id.clone())
        .expect("the group");
    fold(&browser, cx, &wide, true);
    browser.act(
        cx,
        Action::ActivateTab {
            tab: tabs[33].clone(),
        },
    );
    settle(&browser, cx);
    fold(&browser, cx, &wide, false);
    in_view(&browser, cx, &tabs[33]).unwrap_or_else(|e| panic!("after the wide group opens: {e}"));
}
