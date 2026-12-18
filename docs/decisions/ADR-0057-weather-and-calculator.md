# ADR-0057: Weather and Calculator apps

- Status: accepted (2026-12-18; milestone M34, asked by Valerio)

## Context
Valerio asked for the classic apps a desktop is expected to have: a calculator (standard and scientific) and a weather app with "very advanced" features in the spirit of the wind and rain maps people know from the web: wind, rain, layers, forecasts and a map. Both must be our own design, with our own names and icons, EN and IT, and must not need a key or an account. The user space has no floating-point library (soft floats, `core` has no `sqrt` or `sin`), and the weather data must come from a source whose terms allow an operating system's app to call it directly.

## Decision
- **`foddi-math` (`libc/math`).** Elementary functions written from the textbook methods: square root by Newton's method with a final Dekker correction, `exp` with Cody-Waite reduction and a Taylor polynomial, `ln` through the `atanh` series, trigonometric functions with a three-part pi/2 reduction, `atan`, `asin`, `acos`, hyperbolic functions, `pow`, `cbrt`, `hypot`, `factorial`. Host tests compare every function with Rust's `std` in units in the last place (at most 8 ulps; most are 0 or 1).
- **`foddi-calc` (`libc/calc`).** A calculator engine without heap: an expression of numbers, operators with precedence (power and root right-associative), functions and brackets, evaluated with the shunting-yard method; the display shows the running value of the part being typed; percent, repeated equals, memory (MC, MR, M+, M−), 20 history lines, degrees/radians/grads with exact quarter turns, errors (division by zero, undefined, overflow). Number formatting follows the language: `1,234.5` in English, `1.234,5` in Italian. Host tests cover precedence, functions, percent and formatting.
- **Calculator app (`apps/calculator`, version 1.0.0).** Standard (4×6) and Scientific (5×8, with 2nd and hyp) keypads, memory row, history view, angle unit button, full keyboard input, copy and paste of the result.
- **Weather data: Open-Meteo.** `api.open-meteo.com` (forecast) and `geocoding-api.open-meteo.com` (place search), over HTTPS with our TLS client, no key. Open-Meteo's free API allows non-commercial use (under 10,000 calls a day per user, which one desktop never reaches) and its data is under CC BY 4.0: the app shows "Weather data by Open-Meteo.com (CC BY 4.0)" next to the data on both pages. The forecast is current conditions, 48 hours and 10 days in the place's own time zone; the map layer is one request with a 9×7 grid of points around the visible area for 48 hours. Answers are asked gzip-compressed.
- **Base map: Natural Earth.** Land, lakes, country borders and populated places at 1:50m (public domain), converted by `tools/mapgen/gen_map.py` into a small vector format (`assets/maps/world-50m.fmap`, hundredths of a degree) built into the app. The map is equirectangular around the view's centre; layers (wind with moving particles, temperature, rain, clouds, pressure) are coloured from the grid with bilinear interpolation, with a timeline and play button over the 48 hours.
- **Privacy.** The app never asks where the user is: no geolocation and no IP-based guess. Only places the user searches for or saves, and points they click on the map, are sent, as coordinates rounded to two decimals (about 1 km). The settings file `FoddiOS/weather.conf` (units, saved places, current place) stays on the disk. Open-Meteo's own policy says its logs keep the request (and so the coordinates and the IP address) for at most 90 days; the app's privacy note on its start page and the README's privacy section say so.
- **Versions.** Each app has its own Cargo version (1.0.0); packaging apps as separately versioned packages (ADR-0052) will use it when it lands.

## Alternatives
- *MET Norway (api.met.no)*: free and open, but asks that apps do not call it directly from every device (it wants a server in between with caching and an identifying User-Agent); we have no server.
- *Paid APIs with keys (OpenWeather, Tomorrow.io...)*: every user would need an account and a key, which the project's rules keep out of the repository and the images.
- *Raster map tiles (OpenStreetMap)*: the tile servers' usage policy does not allow heavy app traffic, and a built-in vector map works offline.
- *A port of a C math library*: the project writes everything from scratch; the functions needed are few and well documented.

## Consequences
- **Commercial use.** If FoddiOS is ever sold or used commercially, Open-Meteo's terms require a paid plan (or a self-hosted Open-Meteo, which is open source under AGPL-3.0, as a server only). BACKLOG LEG7 records it for Valerio.
- The boot test uses stand-in Open-Meteo answers from `tools/nethelper.py` (made-up numbers, gzip), switched on by `/disk/weather-test-server`.
- The map has no radar or satellite pictures and no model choice; those need sources whose terms allow them.
- The calculator has no programmer mode (hex, bit operations) and no graphing yet.
