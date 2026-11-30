use gpui::TestAppContext;

use super::support::Browser;

#[gpui::test]
fn a_selected_classic_tile_draws_a_one_colour_logo_white_on_its_own_colour(
    cx: &mut TestAppContext,
) {
    const ORANGE_DOT: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let browser = Browser::open(cx);
    browser.act(
        cx,
        ardia_state::Action::UpdateSettings {
            patch: ardia_state::settings::SettingsPatch::new().set("interfaceStyle", "classic"),
            from_sync: false,
        },
    );
    let icon_url = "https://claude.ai/favicon.ico";
    let image = crate::primitives::favicon::decode_data_uri(ORANGE_DOT).expect("a png");
    browser.host.set_favicon_image(icon_url, image);
    let one_colour = browser.new_tab(cx, "https://claude.ai/");
    let other = browser.new_tab(cx, "https://example.org/");
    for tab in [&one_colour, &other] {
        browser.act(
            cx,
            ardia_state::Action::SetPin {
                tab: tab.clone(),
                pin: Some(ardia_state::model::TabPin::TILE),
            },
        );
    }
    browser.act(
        cx,
        ardia_state::Action::UpdatePage {
            tab: one_colour.clone(),
            update: ardia_state::PageUpdate {
                favicon: Some(Some(icon_url.to_owned())),
                ..Default::default()
            },
        },
    );
    browser.host.set_icon_theme(
        one_colour.clone(),
        ardia_theme::IconTheme::Template {
            mean: ardia_theme::RgbaColor::hex(0xD97757),
            spread: 0.01,
        },
    );
    browser.act(cx, ardia_state::Action::ActivateTab { tab: other });
    browser.redraw(cx);
    assert!(
        browser.bounds(cx, "tile-white-glyph").is_none(),
        "an unselected tile keeps its logo's own colours"
    );
    browser.act(cx, ardia_state::Action::ActivateTab { tab: one_colour });
    browser.redraw(cx);
    assert!(
        !browser.view(cx, |view| view.look.glass),
        "the window is classic"
    );
    assert!(
        browser.bounds(cx, "tile-white-glyph").is_some(),
        "the selected classic tile fills with the logo's colour, so the logo is drawn white on it"
    );
}

#[test]
fn a_white_glyph_keeps_the_logo_shape_and_drops_its_colour() {
    let mut logo = image::RgbaImage::new(2, 1);
    logo.put_pixel(0, 0, image::Rgba([217, 119, 87, 255]));
    logo.put_pixel(1, 0, image::Rgba([217, 119, 87, 40]));
    let white = crate::primitives::favicon::white_glyph_pixels(&logo);
    assert_eq!(white.get_pixel(0, 0).0, [255, 255, 255, 255]);
    assert_eq!(white.get_pixel(1, 0).0, [255, 255, 255, 40]);
}
