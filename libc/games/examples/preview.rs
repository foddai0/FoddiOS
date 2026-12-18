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

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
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
