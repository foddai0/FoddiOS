//! Renders the games' pictures to PPM files on the host, to look at them
//! without booting the system: `cargo run --release --example preview -- DIR`.

use foddi_games::r3d::Renderer;
use foddi_games::race::{Controls, Pace, Race};
use foddi_games::scene::{self, World};

fn save(path: &std::path::Path, w: i32, h: i32, pixels: &[u32]) {
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    for &p in pixels {
        out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
    }
    std::fs::write(path, out).unwrap();
}

fn pieces(dir: &std::path::Path) {
    use foddi_gfx::{Canvas, Color, Rect};
    let (w, h) = (70 * 8, 70 * 4);
    let mut px = vec![0u32; (w * h) as usize];
    let mut c = Canvas::new(&mut px, w, h, w as usize);
    let p = foddi_games::art::Pieces::new(70);
    for row in 0..4 {
        for col in 0..8 {
            let dark = (row + col) % 2 == 1;
            let sq = Rect::new(col * 70, row * 70, 70, 70);
            c.fill_rect(sq, Color(if dark { 0x4f74ad } else { 0xc8d5e8 }));
            if row < 2 {
                if col < 6 {
                    p.chess(&mut c, sq.x, sq.y, col as u8 + 1, row == 0, 255);
                }
            } else if col < 4 {
                p.disc(&mut c, sq.x, sq.y, col % 2 == 0, col >= 2);
            }
        }
    }
    save(&dir.join("pieces.ppm"), w, h, &px);
}

static CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1000);

fn clock() -> u64 {
    CLOCK.load(std::sync::atomic::Ordering::Relaxed)
}

/// The app's screens, driven like a person would.
fn screens(dir: &std::path::Path) {
    use foddi_games::ui::{App, HEIGHT, Input, WIDTH, key};
    use foddi_gfx::Canvas;
    let mut app = App::new(foddi_locale::Lang::Italian, clock, 7);
    let mut px = vec![0u32; (WIDTH * HEIGHT) as usize];
    let mut shot = |app: &mut App, name: &str| {
        let mut c = Canvas::new(&mut px, WIDTH, HEIGHT, WIDTH as usize);
        app.draw(&mut c);
        save(&dir.join(format!("{name}.ppm")), WIDTH, HEIGHT, &px);
        for line in app.s.log.drain(..) {
            println!("{name}: {line}");
        }
    };
    let wait = |app: &mut App, ms: u64| {
        for _ in 0..ms / 16 {
            CLOCK.fetch_add(16, std::sync::atomic::Ordering::Relaxed);
            app.input(Input::Tick);
        }
    };
    let click = |app: &mut App, x: i32, y: i32| {
        app.input(Input::Move(x, y));
        app.input(Input::Down(x, y));
        app.input(Input::Up(x, y));
    };
    let square = |col: i32, row: i32| (48 + col * 68 + 34, 48 + row * 68 + 34);
    app.input(Input::Move(500, 300));
    shot(&mut app, "home");
    click(&mut app, 150, 300);
    for (from, to) in [((4, 6), (4, 4)), ((6, 7), (5, 5)), ((5, 7), (2, 4)), ((3, 6), (3, 5))] {
        let (a, b) = (square(from.0, from.1), square(to.0, to.1));
        click(&mut app, a.0, a.1);
        if from == (3, 6) {
            shot(&mut app, "chess-pick");
        }
        click(&mut app, b.0, b.1);
        wait(&mut app, 3200);
    }
    shot(&mut app, "chess");
    app.input(Input::Key(key::ESCAPE));
    click(&mut app, 500, 300);
    for (from, to) in [((1, 5), (2, 4)), ((3, 5), (4, 4)), ((5, 5), (6, 4))] {
        let (a, b) = (square(from.0, from.1), square(to.0, to.1));
        click(&mut app, a.0, a.1);
        click(&mut app, b.0, b.1);
        wait(&mut app, 3200);
    }
    let a = square(2, 6);
    click(&mut app, a.0, a.1);
    shot(&mut app, "draughts");
    app.input(Input::Key(key::ESCAPE));
    click(&mut app, 800, 300);
    wait(&mut app, 400);
    shot(&mut app, "drive-menu");
    app.input(Input::Key(key::ENTER));
    wait(&mut app, 2000);
    shot(&mut app, "drive-count");
    app.input(Input::Key(key::UP));
    wait(&mut app, 6000);
    app.input(Input::Key(key::LEFT));
    wait(&mut app, 300);
    app.input(Input::KeyUp(key::LEFT));
    wait(&mut app, 2500);
    shot(&mut app, "drive-race");
    app.input(Input::Key(key::ESCAPE));
    shot(&mut app, "drive-pause");
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    pieces(&dir);
    screens(&dir);
    if std::env::args().nth(2).as_deref() == Some("pieces") {
        return;
    }
    let mut race = Race::new(Pace::Steady, 3, 1);
    let world = World::new(&race.track);
    let mut r = Renderer::new(896, 504);
    let mut scratch = Vec::new();
    let mut camera = race.player().heading;
    let mut shot = 0;
    let mut frames = 0;
    let t = std::time::Instant::now();
    for tick in 0..60 * 60 {
        let steer = {
            // A stand-in driver for the pictures: follow the middle line.
            let p = race.player();
            let (x, z) = race.track.place(p.at as i32 + 4, 0);
            let want = foddi_games::fixed::atan2(x - p.x, z - p.z);
            foddi_games::fixed::angle_diff(want, p.heading).signum()
        };
        let fast = race.player().kmh() > 105;
        race.step(Controls {
            steer,
            throttle: !fast,
            reverse: false,
            brake: fast && tick % 7 == 0,
        });
        let view = scene::chase(race.player(), &mut camera);
        if tick % 2 == 0 && tick < 600 {
            scene::draw(&mut r, &world, &race, &view, &mut scratch);
            frames += 1;
        }
        if [0, 200, 420, 700, 1100, 1500, 2000, 2600, 3200].contains(&tick) {
            scene::draw(&mut r, &world, &race, &view, &mut scratch);
            save(&dir.join(format!("drive-{shot}.ppm")), r.w, r.h, &r.pixels);
            println!(
                "shot {shot}: tick {tick}, {} polygons, {} km/h",
                r.drawn,
                race.player().kmh()
            );
            shot += 1;
        }
    }
    println!("{frames} frames, {:?} in all", t.elapsed());
}
