// SPDX-License-Identifier: AGPL-3.0-or-later
//! Verb implementations. `status`/`config` and the model registry
//! (`models`) are delivered; the rest fail fast with the roadmap phase
//! that will deliver them.

use std::path::Path;

use avoxado_audio::parse_wav;
use avoxado_core::{Config, Error, Overrides, Paths, Result};
use avoxado_models::Registry;
use tracing::debug;

use crate::cli::{Cli, Verb};

/// The configured capture device, if not the platform default (UI display).
#[cfg(feature = "gui")]
pub fn configured_mic() -> Option<String> {
    let paths = Paths::resolve().ok()?;
    let config = Config::load(None, &paths).ok()?;
    if config.mic == "default" {
        None
    } else {
        Some(config.mic)
    }
}

/// Dispatch the parsed command line. `None` means "run the daemon".
pub fn dispatch(cli: &Cli) -> Result<()> {
    let paths = Paths::resolve()?;
    let mut config = Config::load(None, &paths)?;
    config.apply(&Overrides {
        model: cli.model.clone(),
    });
    debug!(?config, ?paths, "effective configuration");

    match cli.verb.as_ref() {
        // Bare run = the app (double-click behavior): open the sheet GUI
        // when a display exists; otherwise explain the headless path.
        None => {
            let has_display = cfg!(any(windows, target_os = "macos"))
                || std::env::var_os("WAYLAND_DISPLAY").is_some()
                || std::env::var_os("DISPLAY").is_some();
            if has_display {
                #[cfg(feature = "gui")]
                {
                    crate::gui::run(&config, &paths)
                }
                #[cfg(not(feature = "gui"))]
                {
                    Err(Error::NotImplemented {
                        feature: "gui",
                        phase: "rebuild with --features gui, or run `avoxado daemon`",
                    })
                }
            } else {
                Err(Error::Model(
                    "no display available for the app window. For headless \
                     use (trigger keys / switchboard only), run `avoxado daemon`"
                        .to_owned(),
                ))
            }
        }
        #[cfg(unix)]
        Some(Verb::Daemon) => daemon(&config, &paths),
        Some(Verb::Status) => status(&paths),
        Some(Verb::Config) => print_config(&config, &paths),
        Some(Verb::Doctor) => Err(Error::NotImplemented {
            feature: "doctor",
            phase: "P6",
        }),
        Some(Verb::Models) => list_models(&config, &paths),
        Some(Verb::Transcribe { file }) => transcribe(file, &config, &paths),
        Some(Verb::Load { .. }) | Some(Verb::Unload) => Err(Error::NotImplemented {
            feature: "remote model activation",
            phase: "P4 (start/stop work today)",
        }),
        #[cfg(unix)]
        Some(Verb::Start) => control(&paths, &avoxado_switchboard::Request::SessionStart),
        #[cfg(unix)]
        Some(Verb::Stop) => control(&paths, &avoxado_switchboard::Request::SessionStop),
        #[cfg(unix)]
        Some(Verb::Toggle) => control(&paths, &avoxado_switchboard::Request::SessionToggle),
        #[cfg(not(unix))]
        Some(Verb::Daemon | Verb::Start | Verb::Stop | Verb::Toggle) => {
            Err(Error::NotImplemented {
                feature: "Windows command-line session control",
                phase: "use the Avoxado window or hold-to-talk hotkey",
            })
        }
        Some(Verb::Hotkey { binding }) => {
            crate::trigger::register_toggle(binding, &paths).map(|message| println!("{message}"))
        }
        Some(Verb::Gui) => {
            #[cfg(feature = "gui")]
            {
                crate::gui::run(&config, &paths)
            }
            #[cfg(not(feature = "gui"))]
            {
                Err(Error::NotImplemented {
                    feature: "gui",
                    phase: "P5 (rebuild with --features gui)",
                })
            }
        }
    }
}

/// `avoxado` (no verb): the daemon — trigger keys, sessions, typing. The
/// controller runs on its own thread; the main thread prints its event
/// stream until it stops. The GUI attaches its own controller in-process.
#[cfg(unix)]
fn daemon(config: &Config, paths: &Paths) -> Result<()> {
    // Engine: resolve and load the configured model up front.
    let target = config.model.as_deref().ok_or(Error::Model(
        "no model set up yet — run `avoxado gui` once, download a model on \
         the Models screen, and it is remembered here"
            .to_owned(),
    ))?;
    let registry = Registry::new(paths, &config.watch.paths);
    let record = registry.resolve(target)?.ok_or_else(|| {
        Error::Model(format!(
            "no model matches `{target}` (see `avoxado models`)"
        ))
    })?;
    println!("loading model `{}` ({:?})…", record.name, record.kind);
    // With live dictation on, a draft-capable model belongs in the
    // pipeline slot — which only the controller can fill, and where it
    // must also remember the record for later re-slotting. Such a model
    // is handed over as a command below instead of a prebuilt engine.
    #[cfg(feature = "continuous")]
    let via_controller = crate::session::uses_draft_slot(config.continuous.enabled, record.kind);
    #[cfg(not(feature = "continuous"))]
    let via_controller = false;
    let engine = if via_controller {
        None
    } else {
        Some(crate::session::build_engine(&record)?)
    };

    let typer = match avoxado_typer::create_typer() {
        Ok(typer) => typer,
        Err(e) => return Err(Error::Model(format!("text output unavailable: {e}"))),
    };

    let (_watcher, trigger) = if config.trigger.mode == avoxado_core::TriggerMode::Hold {
        match crate::trigger::watch_hold(&config.trigger.key) {
            Ok((watcher, receiver)) => {
                println!("Hold {} to dictate", config.trigger.key);
                (Some(watcher), Some(receiver))
            }
            Err(error) => {
                eprintln!("Hold shortcut unavailable: {error}");
                (None, None)
            }
        }
    } else {
        (None, None)
    };

    let mic = if config.mic == "default" {
        None
    } else {
        Some(config.mic.clone())
    };
    let session = crate::session::Session::spawn(
        engine,
        typer,
        crate::session::Triggers {
            hold: trigger,
            ..Default::default()
        },
        mic,
        #[cfg(feature = "mic")]
        None,
    )
    .map_err(Error::from)?;

    // The daemon has no sheet to configure plug-ins, so they run on their
    // saved settings, exactly as the app last left them — including the
    // ones the user brought.
    let pipeline = crate::plugins::Plugins::discover(&paths.plugins_dir).pipeline(
        &avoxado_core::PluginSettings::load(&paths.plugins_file),
        &avoxado_core::Entitlements::default(),
        &crate::plugins::Context {
            models_dir: &paths.models_dir,
            language: Some(record.language.as_str()),
        },
    );
    session.send(crate::session::Command::SetPipeline {
        audio: pipeline.audio,
        text: pipeline.text,
    });
    session.send(crate::session::Command::SetSegmenter(
        crate::session::load_vad(&paths.models_dir, &config.continuous),
    ));
    if config.continuous.enabled {
        session.send(crate::session::Command::SetContinuous(true));
    }
    crate::session::configure_revision(&session, &config.continuous);
    crate::session::configure_refiner(&session, paths, &config.watch.paths, &config.continuous);
    // Clipboard-on-finish applies to the daemon like any front-end: the
    // controller does the copying, so `avoxado toggle` sessions leave the
    // text paste-able even without a GUI anywhere.
    session.send(crate::session::Command::SetClipboardCopy(
        config.copy_to_clipboard,
    ));
    // After `SetContinuous`, so the controller slots the model into the
    // draft pipeline rather than the legacy engine.
    if via_controller {
        session.send(crate::session::Command::LoadModel(record));
    }

    // Switchboard: the zero-privilege control surface. Compositor
    // shortcuts / scripts / tray tools talk to the daemon here; no `input`
    // group or udev required.
    let subscribers: avoxado_switchboard::Subscribers =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (control_tx, control_rx) =
        crossbeam_channel::bounded::<avoxado_core::ControllerCommand>(16);
    {
        let socket = paths.socket.clone();
        let subs = std::sync::Arc::clone(&subscribers);
        std::thread::Builder::new()
            .name("avoxado-switchboard".to_owned())
            .spawn(move || {
                if let Err(e) = avoxado_switchboard::serve(socket, control_tx, subs) {
                    eprintln!("switchboard: {e}");
                }
            })
            .map_err(Error::from)?;
    }

    // Map switchboard commands onto the controller's richer vocabulary.
    let forwarder = session.command_sender();
    std::thread::Builder::new()
        .name("avoxado-forwarder".to_owned())
        .spawn(move || {
            while let Ok(command) = control_rx.recv() {
                let mapped = match command {
                    avoxado_core::ControllerCommand::StartSession => {
                        crate::session::Command::StartSession
                    }
                    avoxado_core::ControllerCommand::StopSession => {
                        crate::session::Command::StopSession
                    }
                    avoxado_core::ControllerCommand::ToggleSession => {
                        crate::session::Command::ToggleSession
                    }
                    avoxado_core::ControllerCommand::Shutdown => crate::session::Command::Shutdown,
                };
                let _ = forwarder.send(mapped);
            }
        })
        .map_err(Error::from)?;

    println!(
        "control socket: {} — bind a compositor shortcut to",
        paths.socket.display()
    );
    println!("  `avoxado start` / `avoxado stop` for trigger keys without any group membership");

    // Print the controller's event stream until it stops, fanning events
    // out to subscribed switchboard clients as they arrive.
    while let Ok(event) = session.events.recv() {
        print_event(&event);
        // The daemon is invisible by construction: a failure the user's
        // terminal window does not show would otherwise vanish entirely.
        // The same notification switch as the GUI's hidden window governs
        // it, and there is deliberately no click action — starting a GUI
        // next to a running daemon would fight it for the trigger keys.
        #[cfg(all(feature = "tray", target_os = "linux"))]
        if config.notifications.ready {
            notify_failure(&event);
        }
        if let Ok(mut subs) = subscribers.lock() {
            subs.retain(|tx| tx.send(event.clone()).is_ok());
        }
    }
    Ok(())
}

/// Desktop notifications for the dictation failures a headless daemon
/// cannot show — the same path the GUI's hidden window uses, click-less.
#[cfg(all(feature = "tray", target_os = "linux"))]
fn notify_failure(event: &avoxado_core::CoreEvent) {
    const NOTIFY_TIMEOUT_MS: u32 = 6_000;
    match event {
        avoxado_core::CoreEvent::Error { message } => {
            avoxado_tray::notify(
                "dialog-warning",
                "Dictation problem",
                message,
                NOTIFY_TIMEOUT_MS,
            );
        }
        avoxado_core::CoreEvent::MicSilent { device } => {
            avoxado_tray::notify(
                "dialog-warning",
                "Dictation problem",
                &format!("No audio signal from `{device}`."),
                NOTIFY_TIMEOUT_MS,
            );
        }
        _ => {}
    }
}

/// Human-readable event lines for the daemon's stdout.
#[cfg(unix)]
fn print_event(event: &avoxado_core::CoreEvent) {
    use avoxado_core::CoreEvent;
    match event {
        CoreEvent::State(state) => println!("state: {state:?}"),
        CoreEvent::Partial { text } => println!("… {text}"),
        CoreEvent::PartialDraft { stable, tentative } => {
            println!("… {}[{}]", stable, tentative)
        }
        CoreEvent::Final { text, .. } => println!("▶ {text}"),
        CoreEvent::MicLevel { level } => {
            let bars = (level * 20.0) as usize;
            println!(
                "level: {}{:>width$}",
                "█".repeat(bars),
                "",
                width = 20 - bars
            )
        }
        CoreEvent::ModelLoading { name } => println!("model `{name}` loading…"),
        CoreEvent::ModelReady { name, load_ms } => println!("model `{name}` ready in {load_ms}ms"),
        CoreEvent::ModelFailed { name, reason } => println!("model `{name}` FAILED: {reason}"),
        CoreEvent::ModelUnloaded { name } => println!("model `{name}` unloaded"),
        CoreEvent::MicSilent { device } => {
            println!(
                "mic silent: no signal from `{device}` — pick the right device in the GUI Settings"
            )
        }
        CoreEvent::Error { message } => println!("error: {message}"),
        CoreEvent::ModelsChanged => println!("models changed"),
    }
}

/// One-shot switchboard client call (`avoxado start` / `stop`): bind a
/// compositor shortcut to these for trigger keys without any group
/// membership — the daemon's socket does the rest.
#[cfg(unix)]
fn control(paths: &Paths, request: &avoxado_switchboard::Request) -> Result<()> {
    // The hotkey path lives here: a desktop shortcut fires `<exe> toggle`
    // whether or not the app is running. When nothing is listening, start
    // the app detached and forward the request once the socket appears -
    // the hotkey then works from a cold machine, which is how real users
    // actually hit it.
    let mut response = match avoxado_switchboard::call(&paths.socket, request) {
        Ok(response) => response,
        Err(avoxado_switchboard::Error::NoDaemon(_)) => {
            spawn_app_detached()?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                if let Ok(response) = avoxado_switchboard::call(&paths.socket, request) {
                    break response;
                }
                if std::time::Instant::now() >= deadline {
                    return Err(Error::Model(
                        "started Avoxado, but its control socket never appeared".to_owned(),
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        }
        Err(e) => return Err(e.into()),
    };
    if response.ok {
        println!("ok");
        return Ok(());
    }
    if response.message.is_none() {
        return Err(Error::Model("daemon refused the request".to_owned()));
    }
    Err(Error::Model(response.message.take().unwrap_or_default()))
}

/// Launch the app (GUI when a display exists) detached from this process:
/// the child survives the CLI exiting, so the hotkey caller is a
/// short-lived one-shot.
#[cfg(unix)]
fn spawn_app_detached() -> Result<()> {
    use std::os::unix::process::CommandExt;
    let exe =
        std::env::current_exe().map_err(|e| Error::Model(format!("locate executable: {e}")))?;
    std::process::Command::new(&exe)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .map(|_| ())
        .map_err(|e| Error::Model(format!("start {}: {e}", exe.display())))
}

/// `avoxado models`: scan the registry and print one line per model,
/// including unrecognized folders (loud, never silent).
fn list_models(config: &Config, paths: &Paths) -> Result<()> {
    let registry = Registry::new(paths, &config.watch.paths);
    let records = registry.scan()?;
    if records.is_empty() {
        println!(
            "no models found — drop a model folder into {} (or a [[watch]] dir)",
            paths.models_dir.display()
        );
        return Ok(());
    }
    for record in records {
        println!("{}", record.summary());
    }
    Ok(())
}

/// `avoxado transcribe <file>`: one-shot file transcription without any
/// daemon. Resolves the model like the daemon does (`--model` flag or
/// config), decodes the WAV, and prints the recognized text with timing.
fn transcribe(file: &Path, config: &Config, paths: &Paths) -> Result<()> {
    // Model resolution: --model wins over config; neither → explain how.
    let target = config.model.as_deref().ok_or(Error::Model(
        "no model set up yet — run `avoxado gui` once, download a model on \
         the Models screen, and it is remembered here"
            .to_owned(),
    ))?;
    let registry = Registry::new(paths, &config.watch.paths);
    let record = registry.resolve(target)?.ok_or_else(|| {
        Error::Model(format!(
            "no model matches `{target}` (see `avoxado models`)"
        ))
    })?;

    // Audio: WAV only in v0.1 (flac/mp3 land with a codec crate later).
    let bytes = std::fs::read(file).map_err(|source| {
        Error::Io(std::io::Error::new(
            source.kind(),
            format!("read {}: {source}", file.display()),
        ))
    })?;
    let wave = parse_wav(&bytes)?;
    let samples = wave.to_pipeline();
    let duration = wave.duration_secs();
    if samples.is_empty() {
        return Err(Error::Model(format!("{}: no audio", file.display())));
    }

    // Transcribe through the shared engine routing (whisper GGML and the
    // ONNX lane both build here; statically embedded, no system install).
    let started = std::time::Instant::now();
    let mut engine = crate::session::build_engine(&record)?;
    let load_ms = started.elapsed().as_millis() as u64;
    engine.push(&samples);
    let proc_started = std::time::Instant::now();
    let transcript = engine
        .flush()
        .map_err(|e| Error::Model(e.to_string()))?
        .map(|t| t.finals.join(" "))
        .unwrap_or_default();
    let proc_ms = proc_started.elapsed().as_millis();

    println!("{transcript}");
    println!(
        "# {} | {}s audio | load {}ms | transcribe {}ms (RTF {:.2})",
        record.name,
        duration as u64,
        load_ms,
        proc_ms,
        if duration > 0.0 {
            proc_ms as f64 / 1000.0 / duration
        } else {
            0.0
        }
    );
    Ok(())
}

/// `avoxado status`: one glance at socket, config, and the models drop
/// directory.
fn status(paths: &Paths) -> Result<()> {
    println!("avoxado {}", env!("CARGO_PKG_VERSION"));

    let socket_state = if paths.socket.exists() {
        "socket file present"
    } else {
        "no socket file"
    };
    println!("socket:  {} ({socket_state})", paths.socket.display());

    let config_state = if paths.config_file.exists() {
        "present"
    } else {
        "missing — defaults in effect"
    };
    println!("config:  {} ({config_state})", paths.config_file.display());

    println!(
        "models:  {} ({})",
        paths.models_dir.display(),
        models_summary(&paths.models_dir)?
    );
    Ok(())
}

/// `avoxado config`: effective configuration (after CLI overrides) plus the
/// resolved paths it runs against.
fn print_config(config: &Config, paths: &Paths) -> Result<()> {
    println!("{}", config.to_toml()?);
    println!("# resolved paths");
    println!("#   config file : {}", paths.config_file.display());
    println!("#   plug-ins    : {}", paths.plugins_file.display());
    println!("#   models dir  : {}", paths.models_dir.display());
    println!("#   socket      : {}", paths.socket.display());
    Ok(())
}

/// "missing" or "N folder(s)" summary of the models drop directory.
/// The real registry arrives in P1; this is the honest cheap view.
fn models_summary(dir: &Path) -> Result<String> {
    match std::fs::read_dir(dir) {
        // Missing directory is not an error: nothing has been dropped yet.
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok("missing".to_owned()),
        Err(source) => Err(source.into()),
        Ok(entries) => {
            let count = entries
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
                .count();
            Ok(format!("{count} folder(s)"))
        }
    }
}
