//! Weather app model with asynchronous ModelProvider mock loading.
//!
//! The product path requests `weather brussels` through the existing agent
//! ModelProvider mock with a two-second deadline. The first frame is therefore
//! an honest loading state; the completion applies an offline Brussels snapshot
//! and broadcasts Repaint. No network stack or live API is claimed. The typed
//! WeatherProvider seam remains available for a future real transport and for
//! deterministic injected snapshots. Rounded cards are rectangle scanline runs
//! in the shared canvas protocol.

use super::canvas::{self, CanvasOp, RectRun};
use crate::agent::cloud_provider::CloudProvider;
use crate::agent::{Intent, ModelProvider, ProviderError};
use crate::spinlock::IrqSpinLock;
use crate::ui::app::UiEvent;
use crate::ui::theme::Token;
use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicU64, Ordering};

pub const MODEL_FETCH_DELAY_MS: u64 = 2_000;
pub const FORECAST_DAYS: usize = 5;
const CITY_CAP: usize = 24;
const CONDITION_CAP: usize = 24;
const DAY_CAP: usize = 8;
const FORECAST_CONDITION_CAP: usize = 12;
const CARD_RADIUS: i32 = 12;
const CARD_OPS: u64 = 25; // 12 top rows + middle rectangle + 12 bottom rows
const CORNER_INSET: [i32; CARD_RADIUS as usize] = [12, 7, 4, 3, 2, 1, 1, 0, 0, 0, 0, 0];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForecastDay {
    pub day: String,
    pub temperature_c: i16,
    pub condition: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WeatherSnapshot {
    pub city: String,
    pub temperature_c: i16,
    pub condition: String,
    pub humidity_percent: u8,
    pub wind_kph: u16,
    pub forecast: [ForecastDay; FORECAST_DAYS],
}

impl WeatherSnapshot {
    /// Deterministic offline response returned after the ModelProvider delay.
    pub fn mock() -> Self {
        fn day(name: &str, temperature_c: i16, condition: &str) -> ForecastDay {
            ForecastDay {
                day: String::from(name),
                temperature_c,
                condition: String::from(condition),
            }
        }
        Self {
            city: String::from("Brussels"),
            temperature_c: 18,
            condition: String::from("Sunny"),
            humidity_percent: 62,
            wind_kph: 14,
            forecast: [
                day("Tue", 19, "Sun"),
                day("Wed", 17, "Cld"),
                day("Thu", 16, "Rain"),
                day("Fri", 18, "Sun"),
                day("Sat", 20, "Sun"),
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WeatherError {
    Unavailable,
}

/// Part 9.5 seam: transport and parsing live behind this trait, not in the UI.
pub trait WeatherProvider {
    fn current(&self) -> Result<WeatherSnapshot, WeatherError>;
}

pub struct MockWeatherProvider;

impl WeatherProvider for MockWeatherProvider {
    fn current(&self) -> Result<WeatherSnapshot, WeatherError> {
        Ok(WeatherSnapshot::mock())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WeatherStatus {
    Empty,
    Loading,
    Ready,
    Unavailable,
}

#[derive(Clone, Copy)]
struct ForecastModel {
    day: [u8; DAY_CAP],
    day_len: usize,
    condition: [u8; FORECAST_CONDITION_CAP],
    condition_len: usize,
    temperature_c: i16,
}

impl ForecastModel {
    const fn empty() -> Self {
        Self {
            day: [0; DAY_CAP],
            day_len: 0,
            condition: [0; FORECAST_CONDITION_CAP],
            condition_len: 0,
            temperature_c: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct Model {
    status: WeatherStatus,
    generation: u64,
    city: [u8; CITY_CAP],
    city_len: usize,
    condition: [u8; CONDITION_CAP],
    condition_len: usize,
    temperature_c: i16,
    humidity_percent: u8,
    wind_kph: u16,
    forecast: [ForecastModel; FORECAST_DAYS],
}

impl Model {
    const fn empty() -> Self {
        Self {
            status: WeatherStatus::Empty,
            generation: 0,
            city: [0; CITY_CAP],
            city_len: 0,
            condition: [0; CONDITION_CAP],
            condition_len: 0,
            temperature_c: 0,
            humidity_percent: 0,
            wind_kph: 0,
            forecast: [const { ForecastModel::empty() }; FORECAST_DAYS],
        }
    }
}

static MODEL: IrqSpinLock<Model> = IrqSpinLock::new(Model::empty());
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

fn copy_bounded<const CAP: usize>(source: &str) -> ([u8; CAP], usize) {
    let mut out = [0; CAP];
    let take = source.len().min(CAP);
    for (index, byte) in source.as_bytes()[..take].iter().copied().enumerate() {
        out[index] = if (0x20..=0x7e).contains(&byte) {
            byte
        } else {
            b'?'
        };
    }
    (out, take)
}

/// Apply a result only if no reset or newer request has superseded it. Provider
/// code never runs under this lock. Strings are bounded at the model boundary.
fn apply_loaded(loaded: Result<WeatherSnapshot, WeatherError>, generation: u64) -> bool {
    let mut model = MODEL.lock();
    if model.generation != generation {
        return false;
    }
    *model = Model::empty();
    model.generation = generation;
    match loaded {
        Ok(snapshot) => {
            let (city, city_len) = copy_bounded(&snapshot.city);
            let (condition, condition_len) = copy_bounded(&snapshot.condition);
            model.city = city;
            model.city_len = city_len;
            model.condition = condition;
            model.condition_len = condition_len;
            model.temperature_c = snapshot.temperature_c;
            model.humidity_percent = snapshot.humidity_percent;
            model.wind_kph = snapshot.wind_kph;
            for (index, day) in snapshot.forecast.iter().enumerate() {
                let (name, day_len) = copy_bounded(&day.day);
                let (condition, condition_len) = copy_bounded(&day.condition);
                model.forecast[index] = ForecastModel {
                    day: name,
                    day_len,
                    condition,
                    condition_len,
                    temperature_c: day.temperature_c,
                };
            }
            model.status = WeatherStatus::Ready;
        }
        Err(_) => model.status = WeatherStatus::Unavailable,
    }
    true
}

fn notify_repaint() {
    // Presenting the repainted Weather surface damages its compositor region;
    // no global full-screen invalidation is needed here.
    crate::ui::app::broadcast_event(UiEvent::Repaint);
}

/// Synchronous injection seam for deterministic tests and a future real API.
/// The generation increment also makes any older asynchronous callback stale.
pub fn reload_from(provider: &dyn WeatherProvider) {
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    {
        let mut model = MODEL.lock();
        *model = Model::empty();
        model.generation = generation;
    }
    let loaded = provider.current();
    apply_loaded(loaded, generation);
}

pub fn reload() {
    reload_from(&MockWeatherProvider);
}

fn on_model_complete(intent: Option<Intent>, generation: u64) {
    let loaded = match intent {
        Some(Intent::GetWeather) => MockWeatherProvider.current(),
        _ => Err(WeatherError::Unavailable),
    };
    if apply_loaded(loaded, generation) {
        notify_repaint();
    }
}

/// Begin the product's two-second ModelProvider mock request. This function
/// returns immediately; the frame-task callback owns the eventual UI update.
pub fn begin_fetch() -> Result<(), ProviderError> {
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    {
        let mut model = MODEL.lock();
        *model = Model::empty();
        model.generation = generation;
        model.status = WeatherStatus::Loading;
    }
    let provider = CloudProvider::with_delay("mock://weather-brussels", MODEL_FETCH_DELAY_MS);
    let result = provider.request_intent(
        String::from("weather brussels"),
        on_model_complete,
        generation,
    );
    if result.is_err() && apply_loaded(Err(WeatherError::Unavailable), generation) {
        notify_repaint();
    }
    result
}

pub fn reset() {
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    let mut model = MODEL.lock();
    *model = Model::empty();
    model.generation = generation;
}

pub fn status() -> WeatherStatus {
    MODEL.lock().status
}

fn ensure_started() {
    if status() == WeatherStatus::Empty {
        let _ = begin_fetch();
    }
}

/// A tap retries Ready or Unavailable data. Loading remains single-flight.
pub fn tap() {
    if status() != WeatherStatus::Loading {
        let _ = begin_fetch();
    }
}

/// One rectangle from a rounded card. Top and bottom corners use twelve
/// one-pixel rows; the middle is a single rectangle. No floating point or
/// square-root instruction is needed in the ring-3 renderer.
pub fn rounded_card_op(card: RectRun, index: u64) -> Option<CanvasOp> {
    if card.w < (CARD_RADIUS * 2) as u32 || card.h < (CARD_RADIUS * 2) as u32 {
        return None;
    }
    match index {
        0..=11 => {
            let row = index as usize;
            let inset = CORNER_INSET[row];
            Some(canvas::rect(
                card.x + inset,
                card.y + row as i32,
                card.w - (inset * 2) as u32,
                1,
                card.token,
            ))
        }
        12 => Some(canvas::rect(
            card.x,
            card.y + CARD_RADIUS,
            card.w,
            card.h - (CARD_RADIUS * 2) as u32,
            card.token,
        )),
        13..=24 => {
            let row = (index - 13) as usize;
            let inset = CORNER_INSET[CARD_RADIUS as usize - 1 - row];
            Some(canvas::rect(
                card.x + inset,
                card.y + card.h as i32 - CARD_RADIUS + row as i32,
                card.w - (inset * 2) as u32,
                1,
                card.token,
            ))
        }
        _ => None,
    }
}

fn render_title(index: u64) -> Option<CanvasOp> {
    (index == 0).then(|| canvas::text(16, 8, canvas::DISPLAY_SIZE, Token::TextPrimary, "Weather"))
}

fn render_loading(index: u64) -> Option<CanvasOp> {
    match index {
        0 => render_title(index),
        1 => Some(canvas::text(
            16,
            64, canvas::BODY_SIZE,
            Token::Accent,
            "Fetching mock forecast...",
        )),
        2 => Some(canvas::text(
            16,
            96, canvas::BODY_SIZE,
            Token::TextSecondary,
            "ModelProvider delay: 2 s",
        )),
        _ => None,
    }
}

fn render_unavailable(index: u64) -> Option<CanvasOp> {
    match index {
        0 => render_title(index),
        1 => Some(canvas::text(16, 64, canvas::BODY_SIZE, Token::Error, "Weather unavailable")),
        2 => Some(canvas::text(
            16,
            96, canvas::BODY_SIZE,
            Token::TextSecondary,
            "Tap to retry",
        )),
        _ => None,
    }
}

fn forecast_card(width: i32, y: i32, height: i32, day: usize) -> RectRun {
    const GAP: i32 = 8;
    let card_width = crate::ui::metrics::grid_down(
        (width - 32 - GAP * (FORECAST_DAYS as i32 - 1)) / FORECAST_DAYS as i32,
    );
    RectRun {
        x: 16 + day as i32 * (card_width + GAP),
        y,
        w: card_width.max(1) as u32,
        h: height.max(1) as u32,
        token: Token::BgElevated,
    }
}

fn render_ready(model: Model, width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    const MAIN_CARD: u64 = 2;
    const CITY: u64 = MAIN_CARD + CARD_OPS;
    const TEMPERATURE: u64 = CITY + 1;
    const CONDITION: u64 = TEMPERATURE + 1;
    const HUMIDITY: u64 = CONDITION + 1;
    const WIND: u64 = HUMIDITY + 1;
    const FORECAST: u64 = WIND + 1;
    const OPS_PER_DAY: u64 = 4;

    if index == 0 {
        return render_title(index);
    }
    if index == 1 {
        return Some(canvas::text(
            16,
            40, canvas::BODY_SIZE,
            Token::TextSecondary,
            "ModelProvider mock - offline",
        ));
    }
    let compact = height < 400;
    let main_y = if compact { 56 } else { 80 };
    let main_h: i32 = if compact { 96 } else { 224 };
    let main = RectRun {
        x: 16,
        y: main_y,
        w: (width - 32) as u32,
        h: main_h as u32,
        token: Token::SurfaceRaised,
    };
    if (MAIN_CARD..MAIN_CARD + CARD_OPS).contains(&index) {
        return rounded_card_op(main, index - MAIN_CARD);
    }
    let city = core::str::from_utf8(&model.city[..model.city_len]).unwrap_or("Unknown");
    let condition = core::str::from_utf8(&model.condition[..model.condition_len]).unwrap_or("--");
    match index {
        CITY => {
            return Some(canvas::text(32, main_y + 8, canvas::BODY_SIZE, Token::TextPrimary, city));
        }
        TEMPERATURE => {
            return Some(canvas::text(
                32,
                main_y + 32, canvas::DISPLAY_SIZE,
                Token::TextPrimary,
                &format!("{} C", model.temperature_c),
            ));
        }
        CONDITION => {
            return Some(canvas::text(
                32,
                main_y + main_h - 24, canvas::BODY_SIZE,
                Token::Accent,
                condition,
            ));
        }
        HUMIDITY => {
            return Some(canvas::text(
                width - 120,
                main_y + 8, canvas::BODY_SIZE,
                Token::TextSecondary,
                &format!("{}% humidity", model.humidity_percent),
            ));
        }
        WIND => {
            return Some(canvas::text(
                width - 120,
                main_y + 32, canvas::BODY_SIZE,
                Token::TextSecondary,
                &format!("Wind {} km/h", model.wind_kph),
            ));
        }
        _ => {}
    }

    let forecast_y = main_y + main_h + 16;
    let forecast_h = if compact { 72 } else { 144 };
    if index >= FORECAST && index < FORECAST + OPS_PER_DAY * FORECAST_DAYS as u64 {
        let relative = index - FORECAST;
        let day_index = (relative / OPS_PER_DAY) as usize;
        let part = relative % OPS_PER_DAY;
        let day = model.forecast[day_index];
        let card = forecast_card(width, forecast_y, forecast_h, day_index);
        return match part {
            0 => Some(CanvasOp::Rect(card)),
            1 => {
                let name = core::str::from_utf8(&day.day[..day.day_len]).unwrap_or("?");
                Some(canvas::text(
                    card.x + 8,
                    card.y + 8, canvas::BODY_SIZE,
                    Token::TextSecondary,
                    name,
                ))
            }
            2 => Some(canvas::text(
                card.x + 8,
                card.y + 32, canvas::BODY_SIZE,
                Token::TextPrimary,
                &format!("{} C", day.temperature_c),
            )),
            3 => {
                let condition =
                    core::str::from_utf8(&day.condition[..day.condition_len]).unwrap_or("--");
                Some(canvas::text(
                    card.x + 8,
                    card.y + forecast_h - 24, canvas::BODY_SIZE,
                    Token::Accent,
                    condition,
                ))
            }
            _ => None,
        };
    }
    None
}

/// Fetch one dense canvas operation. Five forecast cards use twenty operations;
/// the complete frame remains comfortably below canvas::MAX_OPS.
pub fn render_op(width: i32, height: i32, index: u64) -> Option<CanvasOp> {
    if width < 240 || height < 240 {
        return None;
    }
    ensure_started();
    let model = *MODEL.lock();
    match model.status {
        WeatherStatus::Ready => render_ready(model, width, height, index),
        WeatherStatus::Loading | WeatherStatus::Empty => render_loading(index),
        WeatherStatus::Unavailable => render_unavailable(index),
    }
}
