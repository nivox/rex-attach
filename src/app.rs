use crate::{
    actions, browser, domain::Target, help, preview, protocol, session::resize, shortcuts, stream,
    terminal, theme, tty,
};
use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde_json::json;
use std::io::{self, IsTerminal, Write};
use std::time::Duration;

#[derive(Parser)]
#[command(version, about = "Attach to one terminal block on a local Rex server")]
struct Args {
    /// Rex Unix socket path (otherwise use REX_SERVER or discover a local server).
    #[arg(long)]
    socket: Option<String>,
    /// Session label, full ID, or hexadecimal ID suffix.
    #[arg(long)]
    session: Option<String>,
    /// Block label, full ID, or hexadecimal ID suffix within the session.
    #[arg(long, requires = "session")]
    block: Option<String>,
    /// Restore the initial screen and print it without entering interactive mode.
    #[arg(long, requires_all = ["session", "block"])]
    capture: bool,
    /// Attached terminal renderer.
    #[arg(long, value_enum, default_value = "ansi")]
    renderer: terminal::Backend,
    /// Apply the outer terminal's reported colors to the shared Rex block on attach.
    #[arg(long, conflicts_with_all = ["capture", "no_inherit_theme"])]
    inherit_theme: bool,
    /// Keep the Rex block's theme when attaching.
    #[arg(long)]
    no_inherit_theme: bool,
    /// Embedded terminal images: detect Kitty support, force Kitty, or disable.
    #[arg(long, value_enum, default_value = "auto")]
    images: crate::graphics::output::Mode,
    /// Compatibility flag: interactive attachment always takes ownership.
    #[arg(long = "take", hide = true, conflicts_with = "capture")]
    _take: bool,
    /// Browser preview: detect Kitty support, force Kitty, or use text.
    #[arg(long, value_enum, default_value = "auto")]
    preview: preview::Mode,
    /// Place browser info/preview in a column on the right or a row below.
    #[arg(long, value_enum)]
    preview_layout: Option<browser::PreviewLayout>,
    /// Monospace TTF/OTF font for image previews (otherwise use a system font).
    #[arg(long)]
    preview_font: Option<std::path::PathBuf>,
}

impl Args {
    fn inherits_theme(&self, configured: bool) -> bool {
        self.inherit_theme || (configured && !self.no_inherit_theme)
    }
}

struct Config {
    args: Args,
    socket: String,
    shortcuts: shortcuts::Config,
    graphics: Option<[u32; 2]>,
    theme: Option<theme::Theme>,
}
impl std::ops::Deref for Config {
    type Target = Args;
    fn deref(&self) -> &Args {
        &self.args
    }
}

pub async fn run() -> Result<()> {
    crate::graphics::install_decoder()?;
    let args = Args::parse();
    let shortcuts = shortcuts::Config::load()?;
    if !args.capture {
        ensure!(
            io::stdin().is_terminal() && io::stdout().is_terminal(),
            "interactive mode requires a terminal; use --capture for text output"
        );
        ensure!(
            std::env::var("TERM").as_deref() != Ok("dumb"),
            "TERM=dumb is unsupported"
        );
    }
    let (socket, mut control) = crate::discovery::connect(args.socket.as_deref()).await?;
    let mut args = Config {
        args,
        socket,
        shortcuts,
        graphics: None,
        theme: None,
    };
    let scope = if let Some(session) = &args.session {
        Some(control.resolve_session(session).await?)
    } else {
        None
    };
    let mut selected = if let Some(block) = &args.block {
        let (session, block) = control
            .resolve_targets(scope.as_deref().unwrap(), block)
            .await?;
        Some(Target { session, block })
    } else {
        None
    };
    if args.capture {
        return attach(&args, selected.as_ref().unwrap(), &mut control, None)
            .await
            .map(|_| ());
    }
    let _guard = tty::Guard::enter().context("entering terminal mode")?;
    let mut input = tty::Input::open().context("opening terminal input")?;
    let detect_graphics = !matches!(args.images, crate::graphics::output::Mode::Off)
        || !matches!(args.preview, preview::Mode::Text);
    let inherit_theme = args.inherits_theme(args.shortcuts.inherit_theme);
    let (detected, theme) = preview::probe(&mut input, detect_graphics, inherit_theme).await?;
    args.theme = theme;
    if let Some(g) = &detected {
        tty::set_cell_pixels(g.font.width, g.font.height);
    }
    args.graphics = match args.images {
        crate::graphics::output::Mode::Off => None,
        _ if std::env::var_os("TMUX").is_some() => None,
        crate::graphics::output::Mode::Auto => detected
            .as_ref()
            .map(|g| [u32::from(g.font.width), u32::from(g.font.height)]),
        crate::graphics::output::Mode::Kitty => Some(detected.as_ref().map_or([10, 20], |g| {
            [u32::from(g.font.width), u32::from(g.font.height)]
        })),
    };
    let options =
        preview::Options::detect(args.preview, args.preview_font.as_deref(), detected).await?;
    let mut notice = String::new();
    let mut previous = None;
    let mut browser = browser::Browser::new(
        options,
        args.preview_layout.unwrap_or(args.shortcuts.preview_layout),
        args.shortcuts.browser.clone(),
        args.shortcuts.terminal.clone(),
    );
    loop {
        let target = match selected.take() {
            Some(target) => target,
            None => match browser::browse(
                browser::Request {
                    socket: &args.socket,
                    control: &mut control,
                    scope: scope.as_deref(),
                    input: &mut input,
                    notice: &notice,
                    previous: previous.as_ref(),
                },
                &mut browser,
            )
            .await?
            {
                Some(target) => target,
                None => return Ok(()),
            },
        };
        previous = Some(target.clone());
        match attach(&args, &target, &mut control, Some(&mut input)).await {
            Ok(Flow::Detach) => notice.clear(),
            Ok(Flow::Exit) => return Ok(()),
            Ok(Flow::Switch(next)) => {
                selected = Some(next);
                notice.clear();
            }
            Err(error) => notice = format!("Could not attach: {error:#}"),
        }
    }
}

enum Flow {
    Detach,
    Exit,
    Switch(Target),
}

async fn attach(
    args: &Config,
    target: &Target,
    control: &mut protocol::Control,
    input: Option<&mut tty::Input>,
) -> Result<Flow> {
    crate::session::with_session(control, &target.session, async |control, attached| {
        // Detached blocks can still be attached, but have no window to focus.
        let placed = attached["view"]["windows"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|window| window["layers"].as_array().into_iter().flatten())
            .flat_map(|layer| layer["blocks"].as_array().into_iter().flatten())
            .any(|block| block["block_id"] == target.block);
        if !args.capture && placed {
            control
                .call(
                    "session.focus_block",
                    json!({"session_id":target.session,"block_id":target.block}),
                )
                .await?;
        }
        attach_inner(args, target, control, input).await
    })
    .await
}

async fn attach_inner(
    args: &Config,
    target: &Target,
    control: &mut protocol::Control,
    input: Option<&mut tty::Input>,
) -> Result<Flow> {
    let (mut data, mut state) =
        crate::session::open_terminal(control, &args.socket, target).await?;
    tokio::time::timeout(Duration::from_secs(30), async {
        while !state.is_ready() {
            state.feed(&stream::next_binary(&mut data).await?)?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("snapshot restoration timed out")??;
    if args.capture {
        print!(
            "{}",
            terminal::frame(state.terminal_mut()?, u16::MAX, u16::MAX, false)?
        );
        return Ok(Flow::Exit);
    }
    state.enable_forwarding(crate::vt::Forward {
        clipboard: args.shortcuts.clipboard,
        title: args.shortcuts.title,
    })?;
    control
        .call(
            "session.own_block",
            json!({"session_id":target.session,"block_ids":[target.block],"mode":"take"}),
        )
        .await?;
    if let Some(theme) = &args.theme {
        control
            .call(
                "com.superlogical.terminal.set_theme",
                json!({"session_id":target.session,"block_id":target.block,"args":theme}),
            )
            .await?;
    }
    let flow = interactive(
        target,
        control,
        &mut data,
        &mut state,
        input.context("missing interactive input")?,
        args,
    )
    .await;
    if args.shortcuts.title {
        let _ = tty::restore_title();
    }
    flow
}

async fn interactive(
    target: &Target,
    control: &mut protocol::Control,
    data: &mut protocol::Socket,
    state: &mut terminal::State,
    input_tty: &mut tty::Input,
    config: &Config,
) -> Result<Flow> {
    let bindings = &config.shortcuts.terminal;
    let backend = config.renderer;
    let mut mouse = tty::MouseGuard::enter(false)?;
    let mut keyboard = tty::KeyboardGuard::new();
    let _focus = tty::FocusGuard::enter()?;
    let mut tick = tokio::time::interval(Duration::from_millis(16));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut renderer = terminal::Renderer::new(backend)?.with_graphics(config.graphics)?;
    let mut winch = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change())?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut dimensions = tty::size()?;
    resize(target, control, dimensions).await?;
    let mut dirty = true;
    let mut input = TerminalInput::default();
    let mut keys = shortcuts::Matcher::new(bindings);
    let mut key_deadline = None;
    let mut bytes = [0u8; 4096];
    loop {
        mouse.track(state.terminal()?)?;
        keyboard.track(state.terminal()?)?;
        let events = tokio::select! {
            bytes = stream::next_binary(data) => { state.feed(&bytes?)?; dirty = true; None }
            value = control.next_event() => { let _ = value?; None }
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
            _ = winch.recv() => { dimensions = tty::size()?; resize(target,control,dimensions).await?; dirty = true; None }
            n = input_tty.read(&mut bytes) => {
                let n = n.context("reading terminal input")?;
                if n == 0 { break; }
                let events = keys.feed(&bytes[..n]);
                key_deadline = keys.waiting().then(||tokio::time::Instant::now()+keys.delay());
                Some(events)
            }
            _ = tokio::time::sleep_until(key_deadline.unwrap_or_else(||tokio::time::Instant::now()+Duration::from_secs(3600))), if key_deadline.is_some() => {
                key_deadline=None;
                let events=keys.timeout();
                Some(events)
            }
            _ = tick.tick(), if dirty || renderer.images_pending() => {
                if state.render_held(std::time::Instant::now())? { continue; }
                draw_terminal(&mut renderer, state, dimensions)?;
                dirty = false;
                None
            }
        };
        if let Some(events) = events {
            dirty = true;
            let events = terminal::route_input(state.terminal_mut()?, events, dimensions)?;
            if let Some(action) = crate::session::while_streaming(
                terminal_events(events, &mut keys, &mut input, target, control, input_tty),
                data,
                state,
                |state| draw_terminal(&mut renderer, state, dimensions),
            )
            .await?
            {
                match action {
                    TerminalAction::Navigate(flow) => return Ok(flow),
                    TerminalAction::Help => {
                        renderer.clear_images()?;
                        keyboard.suspend()?;
                        if !help::show_terminal(
                            &config.shortcuts,
                            input_tty,
                            data,
                            state,
                            control,
                            target,
                        )
                        .await?
                        {
                            return Ok(Flow::Exit);
                        }
                        renderer =
                            terminal::Renderer::new(backend)?.with_graphics(config.graphics)?;
                        mouse.resume(state.terminal()?)?;
                        keyboard.track(state.terminal()?)?;
                        dimensions = tty::size()?;
                        dirty = true;
                        keys = shortcuts::Matcher::new(bindings);
                        key_deadline = None;
                    }
                }
            }
        }
    }
    crate::session::while_streaming(input.release(target, control), data, state, |state| {
        draw_terminal(&mut renderer, state, dimensions)
    })
    .await?;
    Ok(Flow::Exit)
}

fn draw_terminal(
    renderer: &mut terminal::Renderer,
    state: &mut terminal::State,
    size: (u16, u16),
) -> Result<bool> {
    let frame = renderer.frame(state.terminal()?, size.0, size.1)?;
    let mut output = state.take_outer_output()?;
    output.push_str(&frame);
    if !output.is_empty() {
        let mut out = io::stdout().lock();
        out.write_all(output.as_bytes())
            .context("drawing terminal screen")?;
        out.flush().context("flushing terminal screen")?;
    }
    Ok(renderer.images_pending())
}

enum TerminalAction {
    Navigate(Flow),
    Help,
}

#[derive(Default)]
struct TerminalInput {
    bytes: Vec<u8>,
    buttons: crate::mouse::Buttons,
}
impl TerminalInput {
    async fn mouse(
        &mut self,
        mouse: crate::mouse::Mouse,
        target: &Target,
        control: &mut protocol::Control,
    ) -> Result<()> {
        send_input(&mut self.bytes, target, control).await?;
        send_mouse(mouse, target, control).await?;
        self.buttons.record(mouse);
        Ok(())
    }
    async fn release(&mut self, target: &Target, control: &mut protocol::Control) -> Result<()> {
        send_input(&mut self.bytes, target, control).await?;
        for mouse in self.buttons.releases() {
            send_mouse(mouse, target, control).await?;
        }
        Ok(())
    }
}

async fn send_mouse(
    mouse: crate::mouse::Mouse,
    target: &Target,
    control: &mut protocol::Control,
) -> Result<()> {
    control
        .call(
            "block.event",
            json!({"session_id":target.session,"block_id":target.block,"event":mouse.event()}),
        )
        .await?;
    Ok(())
}

async fn terminal_events(
    events: Vec<shortcuts::Event>,
    keys: &mut shortcuts::Matcher,
    input: &mut TerminalInput,
    target: &Target,
    control: &mut protocol::Control,
    tty: &mut tty::Input,
) -> Result<Option<TerminalAction>> {
    let mut events = events.into_iter();
    while let Some(event) = events.next() {
        match event {
            shortcuts::Event::Mouse(mouse) => {
                input.mouse(mouse, target, control).await?;
            }
            shortcuts::Event::Raw(bytes) => input.bytes.extend(bytes),
            shortcuts::Event::Focus(true) => {
                // Keep earlier input ordered before reclaiming the block.
                send_input(&mut input.bytes, target, control).await?;
                crate::session::reclaim(target, control).await?;
            }
            shortcuts::Event::Focus(false) => {}
            shortcuts::Event::Action(action, bytes) if action == "client.send_prefix" => {
                input
                    .bytes
                    .extend_from_slice(shortcuts::first_token(&bytes));
            }
            shortcuts::Event::Action(action, _) => {
                input.release(target, control).await?;
                let flow = if action == "client.shortcuts" {
                    TerminalAction::Help
                } else if action == "client.detach" {
                    TerminalAction::Navigate(Flow::Detach)
                } else {
                    TerminalAction::Navigate(Flow::Switch(
                        actions::terminal_action(control, target, action).await?,
                    ))
                };
                let mut rest: Vec<u8> = events.flat_map(shortcuts::Event::bytes).collect();
                rest.extend(keys.remaining());
                tty.unread(&rest);
                return Ok(Some(flow));
            }
        }
    }
    send_input(&mut input.bytes, target, control).await?;
    Ok(None)
}
async fn send_input(
    input: &mut Vec<u8>,
    target: &Target,
    control: &mut protocol::Control,
) -> Result<()> {
    let valid = match std::str::from_utf8(input) {
        Ok(_) => input.len(),
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(e) => return Err(e.into()),
    };
    if valid > 0 {
        let text = std::str::from_utf8(&input[..valid])?;
        control
            .call(
                "com.superlogical.terminal.write",
                json!({"session_id":target.session,"block_id":target.block,"args":{"data":text}}),
            )
            .await?;
        input.drain(..valid);
    }
    Ok(())
}

#[cfg(test)]
mod attach_tests {
    use super::*;
    use crate::protocol::{Io, Socket, next_json};
    use futures_util::SinkExt;
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{Message, protocol::Role},
    };

    #[test]
    fn theme_inheritance_defaults_on_and_cli_overrides_the_config() -> Result<()> {
        let default = shortcuts::Config::parse(json!({}))?;
        let enabled = shortcuts::Config::parse(json!({"inherit_theme": true}))?;
        let disabled = shortcuts::Config::parse(json!({"inherit_theme": false}))?;
        let args = Args::try_parse_from(["rex-attach"])?;
        assert!(args.inherits_theme(default.inherit_theme));
        assert!(args.inherits_theme(enabled.inherit_theme));
        assert!(!args.inherits_theme(disabled.inherit_theme));
        assert!(
            Args::try_parse_from(["rex-attach", "--inherit-theme"])?
                .inherits_theme(disabled.inherit_theme)
        );
        assert!(
            !Args::try_parse_from(["rex-attach", "--no-inherit-theme"])?
                .inherits_theme(enabled.inherit_theme)
        );
        assert!(
            Args::try_parse_from(["rex-attach", "--no-inherit-theme", "--inherit-theme"]).is_err()
        );
        assert!(shortcuts::Config::parse(json!({"inherit_theme": "false"})).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn mouse_rpc_order_preserves_text_and_releases_without_replay() -> Result<()> {
        let (mut control, mut server) = crate::test_support::control_pair().await?;
        let target = Target {
            session: "s".into(),
            block: "b".into(),
        };
        let press = crate::mouse::Mouse::parse(b"\x1b[<0;110;5M").unwrap();
        let serve = async {
            for (method, value, fail) in [
                (
                    "com.superlogical.terminal.write",
                    json!({"args":{"data":"before"}}),
                    false,
                ),
                ("block.event", json!({"event":press.event()}), false),
                (
                    "block.event",
                    json!({"event":crate::mouse::Mouse { release: true, ..press }.event()}),
                    false,
                ),
                (
                    "com.superlogical.terminal.write",
                    json!({"args":{"data":"after"}}),
                    false,
                ),
                ("block.event", json!({"event":press.event()}), true),
            ] {
                let request = protocol::next_json(&mut server).await?;
                assert_eq!(request["method"], method);
                let field = if method == "block.event" {
                    "event"
                } else {
                    "args"
                };
                assert_eq!(request["payload"][field], value[field]);
                crate::test_support::reply(&mut server, &request, json!({}), fail).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let client = async {
            let mut input = TerminalInput::default();
            input.bytes.extend(b"before");
            input.mouse(press, &target, &mut control).await?;
            input.release(&target, &mut control).await?;
            input.bytes.extend(b"after");
            input.release(&target, &mut control).await?;
            assert!(input.mouse(press, &target, &mut control).await.is_err());
            assert!(
                input.buttons.releases().is_empty(),
                "failed input must never be replayed"
            );
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(serve, client)?;
        Ok(())
    }

    #[tokio::test]
    async fn interactive_attach_focuses_placed_blocks_and_cleans_up_failures() -> Result<()> {
        for (capture, placed) in [(false, true), (true, true), (false, false)] {
            let (a, b) = tokio::io::duplex(65536);
            let a: Box<dyn Io> = Box::new(a);
            let b: Box<dyn Io> = Box::new(b);
            let client: Socket = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
            let mut server: Socket = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
            let server_task = async {
                next_json(&mut server).await?;
                server
                    .send(Message::text(
                        json!({"type":"welcome","api_revision":11}).to_string(),
                    ))
                    .await?;
                let mut methods = vec!["session.attach"];
                if !capture && placed {
                    methods.push("session.focus_block");
                }
                methods.extend(["data.connect", "session.detach"]);
                for method in methods {
                    let request = next_json(&mut server).await?;
                    assert_eq!(request["method"], method);
                    assert_eq!(request["payload"]["session_id"], "session:test");
                    if method == "session.focus_block" {
                        assert_eq!(request["payload"]["block_id"], "block:test");
                    }
                    let reply = if method == "data.connect" {
                        json!({"type":"response","id":request["id"],"error":{"code":"not_found","message":"test data unavailable"}})
                    } else {
                        let payload = if method == "session.attach" && placed {
                            json!({"view":{"windows":[{"layers":[{"blocks":[{"block_id":"block:test"}]}]}]}})
                        } else {
                            json!({})
                        };
                        json!({"type":"response","id":request["id"],"payload":payload})
                    };
                    server.send(Message::text(reply.to_string())).await?;
                }
                Ok::<_, anyhow::Error>(())
            };
            let client_task = async {
                let mut control = protocol::Control::hello(client).await?;
                let mut cli = Args::parse_from(["rex-attach", "--socket", "/unused"]);
                cli.capture = capture;
                let args = Config {
                    args: cli,
                    socket: "/unused".into(),
                    shortcuts: shortcuts::Config::load()?,
                    graphics: None,
                    theme: None,
                };
                let target = Target {
                    session: "session:test".into(),
                    block: "block:test".into(),
                };
                assert!(attach(&args, &target, &mut control, None).await.is_err());
                Ok::<_, anyhow::Error>(())
            };
            tokio::try_join!(server_task, client_task)?;
        }
        Ok(())
    }
    #[tokio::test]
    async fn fragmented_utf8_is_buffered_and_forwarded_once() -> Result<()> {
        let (mut control, mut server) = crate::test_support::control_pair().await?;
        let target = Target {
            session: "s".into(),
            block: "b".into(),
        };
        let serve = async {
            for expected in ["h", "界"] {
                let request = protocol::next_json(&mut server).await?;
                assert_eq!(request["payload"]["args"]["data"], expected);
                crate::test_support::reply(&mut server, &request, json!({}), false).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let client = async {
            let mut pending = vec![b'h', 0xe7];
            send_input(&mut pending, &target, &mut control).await?;
            assert_eq!(pending, vec![0xe7]);
            pending.extend([0x95, 0x8c]);
            send_input(&mut pending, &target, &mut control).await?;
            assert!(pending.is_empty());
            pending.push(0xff);
            assert!(
                send_input(&mut pending, &target, &mut control)
                    .await
                    .is_err()
            );
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(serve, client)?;
        Ok(())
    }
}
