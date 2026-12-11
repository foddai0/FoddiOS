//! Renders a sheet of icons to build/icons.ppm (host test) to check them by eye.

use foddi_gfx::{Canvas, Color, icon, icons};

#[test]
fn icon_sheet() {
    let list = [
        icons::FOLDER,
        icons::SETTINGS,
        icons::TRASH_2,
        icons::HOUSE,
        icons::SEARCH,
        icons::MONITOR,
        icons::WIFI,
        icons::USER,
        icons::POWER,
        icons::LOCK,
        icons::SPARKLES,
        icons::FILE_TEXT,
        icons::HARD_DRIVE,
        icons::CHEVRON_RIGHT,
        icons::PALETTE,
        icons::ACCESSIBILITY,
        icons::SHIELD,
        icons::REFRESH_CW,
        icons::BLUETOOTH,
        icons::CLIPBOARD_PASTE,
    ];
    let (w, h) = (20 * 52, 3 * 70);
    let mut px = vec![0x1c1b1fu32; (w * h) as usize];
    let mut c = Canvas::new(&mut px, w, h, w as usize);
    for (i, ic) in list.iter().enumerate() {
        let x = i as i32 * 52 + 4;
        icon::draw(&mut c, *ic, x, 4, 16, Color::hex(0xf2f1f4));
        icon::draw(&mut c, *ic, x, 28, 24, Color::hex(0xf2f1f4));
        icon::draw(&mut c, *ic, x, 60, 48, Color::hex(0xec7a32));
        icon::draw_weight(&mut c, *ic, x, 120, 48, Color::hex(0xffffff), 3);
    }
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    for p in &px {
        out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    std::fs::create_dir_all("../../build").unwrap();
    std::fs::write("../../build/icons.ppm", out).unwrap();
}
