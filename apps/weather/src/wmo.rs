//! Weather codes (WMO code table 4677, as Open-Meteo reports them) to a
//! description and an icon.

use foddi_gfx::icon::Icon;
use foddi_gfx::{Color, icons};

/// The catalog key of the description of `code`.
pub fn description(code: u8) -> &'static str {
    match code {
        0 => "weather.code.clear",
        1 => "weather.code.mainly_clear",
        2 => "weather.code.partly_cloudy",
        3 => "weather.code.overcast",
        45 | 48 => "weather.code.fog",
        51 | 53 | 55 => "weather.code.drizzle",
        56 | 57 => "weather.code.freezing_drizzle",
        61 => "weather.code.light_rain",
        63 => "weather.code.rain",
        65 => "weather.code.heavy_rain",
        66 | 67 => "weather.code.freezing_rain",
        71 | 73 | 75 | 77 => "weather.code.snow",
        80..=82 => "weather.code.showers",
        85 | 86 => "weather.code.snow_showers",
        95 => "weather.code.thunderstorm",
        96 | 99 => "weather.code.thunderstorm_hail",
        _ => "weather.code.unknown",
    }
}

/// The icon of `code`, by day or by night.
pub fn icon(code: u8, day: bool) -> Icon {
    match code {
        0 => {
            if day {
                icons::SUN
            } else {
                icons::MOON
            }
        }
        1 | 2 => {
            if day {
                icons::CLOUD_SUN
            } else {
                icons::CLOUD_MOON
            }
        }
        3 => icons::CLOUD,
        45 | 48 => icons::CLOUD_FOG,
        51..=57 => icons::CLOUD_DRIZZLE,
        61..=67 | 80..=82 => icons::CLOUD_RAIN,
        71..=77 | 85 | 86 => icons::CLOUD_SNOW,
        95..=99 => icons::CLOUD_LIGHTNING,
        _ => icons::CLOUD,
    }
}

/// The icon's colour: warm for sun, blue for rain, grey for clouds.
pub fn tint(code: u8, day: bool) -> Color {
    match code {
        0 | 1 if day => Color::hex(0xf59e0b),
        0 | 1 => Color::hex(0xa5b4fc),
        2 if day => Color::hex(0xfbbf24),
        51..=67 | 80..=82 => Color::hex(0x38bdf8),
        71..=77 | 85 | 86 => Color::hex(0xbae6fd),
        95..=99 => Color::hex(0xa78bfa),
        _ => Color::hex(0x94a3b8),
    }
}
