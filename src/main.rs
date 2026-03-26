#![windows_subsystem = "windows"]
use std::{env, fs, num::NonZeroU32, path::PathBuf, rc::Rc, time::{Duration, Instant}};

use chrono::{Local, NaiveTime, Timelike};
use rand::Rng;
use serde::Deserialize;
use softbuffer::{Context, Surface};
use soloud::{audio, AudioExt, LoadExt, Soloud};
use winit::{
    dpi::{LogicalSize, PhysicalPosition},
    event::{Event, MouseButton, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    keyboard::{Key, NamedKey},
    platform::windows::WindowBuilderExtWindows,
    window::{WindowBuilder, WindowButtons},
};
use tiny_skia::{Color, Paint, Pixmap, PixmapPaint, Transform};

#[derive(Deserialize, Debug, Clone)]
struct Config {
    alarm: AlarmConfig,
}

#[derive(Deserialize, Debug, Clone)]
struct AlarmConfig {
    base_time: String,
    distance_seconds: i64,
    volume: f32,
    speed: f32,
}

fn get_state_file_path() -> PathBuf {
    env::temp_dir().join("cirno_alarm.state")
}

fn get_audio_lock_path() -> PathBuf {
    env::temp_dir().join("cirno_audio.lock")
}

fn try_acquire_audio_lock() -> bool {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(get_audio_lock_path())
        .is_ok()
}

fn clear_alarm_states() {
    let _ = fs::remove_file(get_state_file_path());
    let _ = fs::remove_file(get_audio_lock_path());
}

fn load_config() -> Option<Config> {
    if let Ok(content) = fs::read_to_string("cirno_alarm_config.toml") {
        toml::from_str(&content).ok()
    } else {
        None
    }
}

fn pick_random_ringtone() -> Option<PathBuf> {
    let paths: Vec<_> = fs::read_dir("ringtones")
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
            ext == "mp3" || ext == "wav" || ext == "ogg"
        })
        .collect();

    if paths.is_empty() { return None; }
    let mut rng = rand::thread_rng();
    Some(paths[rng.gen_range(0..paths.len())].clone())
}

fn main() {
    let config = load_config();
    let mut last_trigger_id = None;

    let event_loop = EventLoop::new().unwrap();
    let window = Rc::new(WindowBuilder::default()
        .with_inner_size(LogicalSize::new(128, 128))
        .with_title("Cirno by Arrokoth233")
        .with_decorations(false)
        .with_skip_taskbar(true)
        .with_resizable(false)
        .with_enabled_buttons(WindowButtons::CLOSE)
        .with_transparent(true)
        .with_visible(false)
        .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
        .build(&event_loop)
        .unwrap());

    let context = Context::new(window.clone()).unwrap();
    let mut surface = Surface::new(&context, window.clone()).unwrap();

    let mut pixmap = Pixmap::new(
        (128.0 * window.scale_factor()) as u32,
        (128.0 * window.scale_factor()) as u32,
    ).unwrap();
    let pixmap_btn = Pixmap::decode_png(include_bytes!("./cirno.png")).unwrap();
    let mut paint = Paint::default();
    paint.anti_alias = true;

    let mut pressing = false;
    let mut sl = Soloud::default().unwrap();
    let mut ba = audio::Wav::default();
    ba.load_mem(include_bytes!("./ba.wav")).unwrap();
    let mut ka = audio::Wav::default();
    ka.load_mem(include_bytes!("./ka.wav")).unwrap();

    let mut moving = false;
    let mut audio_leader = false;
    let mut current_ringtone = audio::Wav::default();
    let mut rng = rand::thread_rng();
    
    let base_speed = config.as_ref().map(|c| c.alarm.speed).unwrap_or(5.0);
    
    let mut vel_x = rng.gen_range((base_speed * 0.8)..=(base_speed * 1.2));
    let mut vel_y = rng.gen_range((base_speed * 0.8)..=(base_speed * 1.2));

    if rng.gen_bool(0.5) { vel_x = -vel_x; }
    if rng.gen_bool(0.5) { vel_y = -vel_y; }

    let mut ka_play_time: Option<Instant> = None;

    clear_alarm_states();

    event_loop.run(move |event, elwt| {
        elwt.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(16)));

        match event {
            Event::AboutToWait => {
                let now = Local::now();
                
                if let Some(cfg) = &config {
                    if let Ok(base) = NaiveTime::parse_from_str(&cfg.alarm.base_time, "%H:%M:%S") {
                        let current_secs = now.time().num_seconds_from_midnight() as i64;
                        let base_secs = base.num_seconds_from_midnight() as i64;
                        let diff = current_secs - base_secs;
                        let d = cfg.alarm.distance_seconds.abs();
                        
                        let mut is_trigger_window = false;
                        let mut current_k = 0;

                        if d == 0 {
                            if diff >= 0 && diff <= 2 { is_trigger_window = true; }
                        } else {
                            let rem = diff.rem_euclid(d);
                            if rem <= 2 {
                                is_trigger_window = true;
                                current_k = diff.div_euclid(d);
                            }
                        }

                        let trigger_id = (now.date_naive(), current_k);
                        if is_trigger_window && last_trigger_id != Some(trigger_id) {
                            if !get_state_file_path().exists() {
                                let _ = fs::write(get_state_file_path(), "trigger");
                            }
                            last_trigger_id = Some(trigger_id);
                        }
                    }
                }

                let should_move = get_state_file_path().exists();
                if should_move && !moving {
                    moving = true;
                    audio_leader = try_acquire_audio_lock();
                } else if !should_move && moving {
                    moving = false;
                    audio_leader = false;
                    ka_play_time = None;
                    sl.stop_all();
                }

                if moving {
                    if let Some(monitor) = window.current_monitor() {
                        let monitor_size = monitor.size();
                        let window_size = window.outer_size();
                        let mut pos = window.outer_position().unwrap_or(PhysicalPosition::new(0, 0));

                        let mut new_x = pos.x + vel_x as i32;
                        let mut new_y = pos.y + vel_y as i32;
                        let mut hit_wall = false;

                        if new_x <= 0 {
                            new_x = 0;
                            vel_x = vel_x.abs();
                            hit_wall = true;
                        } else if new_x + window_size.width as i32 >= monitor_size.width as i32 {
                            new_x = monitor_size.width as i32 - window_size.width as i32;
                            vel_x = -vel_x.abs();
                            hit_wall = true;
                        }

                        if new_y <= 0 {
                            new_y = 0;
                            vel_y = vel_y.abs();
                            hit_wall = true;
                        } else if new_y + window_size.height as i32 >= monitor_size.height as i32 {
                            new_y = monitor_size.height as i32 - window_size.height as i32;
                            vel_y = -vel_y.abs();
                            hit_wall = true;
                        }

                        window.set_outer_position(PhysicalPosition::new(new_x, new_y));

                        if hit_wall {
                            sl.play(&ba);
                            ka_play_time = Some(Instant::now() + Duration::from_millis(500));
                        }
                    }

                    if let Some(t) = ka_play_time {
                        if Instant::now() >= t {
                            sl.play(&ka);
                            ka_play_time = None;
                        }
                    }

                    if audio_leader && sl.voice_count() == 0 {
                        if let Some(ring_path) = pick_random_ringtone() {
                            if current_ringtone.load(ring_path).is_ok() {
                                let handle = sl.play(&current_ringtone);
                                if let Some(cfg) = &config {
                                    sl.set_volume(handle, cfg.alarm.volume);
                                }
                            }
                        }
                    }
                    window.request_redraw();
                }
            },
            Event::Resumed => {
                window.set_visible(true);
            },
            Event::WindowEvent { window_id, ref event } if window.id() == window_id => {
                match event {
                    WindowEvent::KeyboardInput { event, .. } => {
                        if event.logical_key == Key::Named(NamedKey::Escape) {
                            clear_alarm_states();
                            std::process::exit(0);
                        }
                    }
                    WindowEvent::MouseInput { state, button, .. } => {
                        if state.is_pressed() && button == &MouseButton::Left {
                            if moving {
                                clear_alarm_states();
                                moving = false;
                                ka_play_time = None;
                            }
                            sl.stop_all();
                            sl.play(&ba);
                            pressing = true;
                            window.drag_window().unwrap();
                            window.request_redraw();
                        } else if !state.is_pressed() && button == &MouseButton::Left {
                            sl.stop_all();
                            sl.play(&ka);
                            pressing = false;
                            window.request_redraw();
                        }
                    }
                    WindowEvent::CloseRequested => {
                        clear_alarm_states();
                        std::process::exit(0);
                    }
                    WindowEvent::RedrawRequested => {
                        pixmap.fill(Color::TRANSPARENT);
                        let scale_factor = window.scale_factor() as f32;
                        pixmap = Pixmap::new(
                            (128.0 * scale_factor) as u32,
                            (128.0 * scale_factor) as u32,
                        ).unwrap();

                        let mut transf = if pressing {
                            let x = (window.inner_size().width as f32 - window.inner_size().width as f32 * 0.9) / 2.0;
                            Transform::identity().pre_translate(x / scale_factor, x / scale_factor).pre_scale(0.9, 0.9)
                        } else {
                            Transform::identity().pre_scale(1.0, 1.0)
                        };
                        transf = transf.post_scale(scale_factor, scale_factor);

                        pixmap.draw_pixmap(0, 0, pixmap_btn.as_ref(), &PixmapPaint {
                            opacity: 1.0,
                            blend_mode: tiny_skia::BlendMode::Color,
                            quality: tiny_skia::FilterQuality::Bicubic,
                        }, transf, None);

                        surface.resize(
                            NonZeroU32::new(window.inner_size().width).unwrap(),
                            NonZeroU32::new(window.inner_size().height).unwrap(),
                        ).unwrap();
                        
                        let mut buffer = surface.buffer_mut().unwrap();
                        let data = pixmap.data();
                        let (width, height) = (pixmap.width(), pixmap.height());
                        
                        for i in 0..(width * height) as usize {
                            buffer[i] = (data[i * 4 + 2] as u32)
                                | (data[i * 4 + 1] as u32) << 8
                                | (data[i * 4 + 0] as u32) << 16
                                | (data[i * 4 + 3] as u32) << 24;
                        }

                        buffer.present().unwrap();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }).unwrap();
}
