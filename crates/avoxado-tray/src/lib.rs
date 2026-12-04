// SPDX-License-Identifier: AGPL-3.0-or-later
//! System tray integration for Avoxado.
//!
//! Freedesktop StatusNotifierItem (SNI) service over D-Bus using zbus,
//! plus the native com.canonical.dbusmenu shown by the desktop's tray host.

#![cfg(target_os = "linux")]

use avoxado_core::SessionState;
use crossbeam_channel::Sender;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tracing::debug;

/// Action triggered by the user interacting with the tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    StartRecording,
    StopRecording,
    ResumeRecording,
    CopyLatestTranscript,
    OpenSheet,
    TogglePill,
    Quit,
}

/// The three tray pixmaps, prerendered by the front end in the SNI
/// IconPixmap form: (width, height, ARGB32 bytes, row-major). The tray
/// crate stays decode-free; the art flows in already rasterized.
#[derive(Clone)]
pub struct TrayIcons {
    idle: (i32, i32, Vec<u8>),
    listening: (i32, i32, Vec<u8>),
    paused: (i32, i32, Vec<u8>),
}

impl TrayIcons {
    /// Build from the idle, listening and paused pixmaps. Closing shows
    /// the idle art.
    pub fn new(
        idle: (i32, i32, Vec<u8>),
        listening: (i32, i32, Vec<u8>),
        paused: (i32, i32, Vec<u8>),
    ) -> Self {
        Self {
            idle,
            listening,
            paused,
        }
    }

    fn for_state(&self, state: SessionState) -> &(i32, i32, Vec<u8>) {
        match state {
            SessionState::Listening => &self.listening,
            SessionState::Paused => &self.paused,
            _ => &self.idle,
        }
    }
}

impl Default for TrayIcons {
    fn default() -> Self {
        // A transparent placeholder until the front end hands over the
        // real art; a 1x1 transparent pixmap renders as nothing.
        Self::new(
            (1, 1, vec![0, 0, 0, 0]),
            (1, 1, vec![0, 0, 0, 0]),
            (1, 1, vec![0, 0, 0, 0]),
        )
    }
}

/// Shared tray state updated by the app.
struct SharedState {
    state: SessionState,
    transcript_available: bool,
    menu_revision: u32,
    model: String,
    icons: TrayIcons,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            state: SessionState::Idle,
            transcript_available: false,
            menu_revision: 1,
            model: String::new(),
            icons: TrayIcons::default(),
            wake: None,
        }
    }
}

fn dispatch_action(tx: &Sender<TrayAction>, shared: &Mutex<SharedState>, action: TrayAction) {
    if tx.try_send(action).is_ok() {
        let wake = shared.lock().ok().and_then(|state| state.wake.clone());
        if let Some(wake) = wake {
            wake();
        }
    }
}

/// D-Bus interface implementing org.kde.StatusNotifierItem.
/// Clone: the builder is re-attempted while a form-handoff parent still
/// holds the well-known bus name (see the retry loop in `spawn_tray`).
#[derive(Clone)]
struct StatusNotifierItem {
    action_tx: Sender<TrayAction>,
    shared: Arc<Mutex<SharedState>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItem {
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "avoxado"
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "Avoxado"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        // Tray hosts can hide passive items, including the restore menu.
        "Active"
    }

    /// The tray shows Avoxado's own art. The name resolves to the icon
    /// the launcher installs into the user's hicolor theme; hosts that
    /// prefer pixmaps use the IconPixmap below instead (COSMIC prefers
    /// the name, so it must resolve).
    #[zbus(property)]
    fn icon_name(&self) -> &str {
        "avoxado"
    }

    /// The avocado mark, tinted per session state (red dot while
    /// listening, amber while paused). Hosts re-read this on NewIcon.
    #[zbus(property)]
    fn icon_pixmap(&self) -> (i32, i32, Vec<u8>) {
        let guard = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        guard.icons.for_state(guard.state).clone()
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        true
    }

    /// Fallback for hosts that call Activate directly.
    fn activate(&self, x: i32, y: i32) {
        self.context_menu(x, y);
    }

    /// User middle-clicked or secondary-clicked: toggle status pill.
    fn secondary_activate(&self, _x: i32, _y: i32) {
        dispatch_action(&self.action_tx, &self.shared, TrayAction::TogglePill);
    }

    /// Context menu / right click: open the main sheet. Hosts that lack a
    /// dbusmenu call this; hosts with one use the menu below.
    fn context_menu(&self, _x: i32, _y: i32) {
        dispatch_action(&self.action_tx, &self.shared, TrayAction::OpenSheet);
    }

    /// The object path of our com.canonical.dbusmenu tree. COSMIC and
    /// AppIndicator hosts read this to render the native menu.
    #[zbus(property)]
    fn menu(&self) -> zbus::fdo::Result<zbus::zvariant::ObjectPath<'static>> {
        zbus::zvariant::ObjectPath::try_from(MENU_PATH)
            .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))
    }

    /// Tooltip: (icon name, pixmap, title, description).
    #[zbus(property)]
    fn tooltip(&self) -> Tooltip {
        let guard = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        let text = match guard.state {
            SessionState::Idle => "Ready to record",
            SessionState::Listening => "Recording",
            SessionState::Paused => "Recording paused",
            SessionState::Closing => "Finishing transcription",
        };
        (
            String::new(),
            vec![guard.icons.for_state(guard.state).clone()],
            "Avoxado".to_owned(),
            text.to_owned(),
        )
    }
}

/// SNI tooltip shape: (icon name, pixmaps, title, description).
type Tooltip = (String, Vec<(i32, i32, Vec<u8>)>, String, String);

/// One dbusmenu item's properties, keyed by property name.
type ItemProps = std::collections::HashMap<String, zbus::zvariant::Value<'static>>;
type MenuLayout = (i32, ItemProps, Vec<zbus::zvariant::Value<'static>>);

/// Minimal com.canonical.dbusmenu tree routed to the same
/// actions as the SNI methods. Enough for COSMIC's status applet and
/// GNOME's AppIndicator host to render a working right-click menu.
/// Clone: see the retry loop in `spawn_tray`.
#[derive(Clone)]
struct DbusMenu {
    action_tx: Sender<TrayAction>,
    shared: Arc<Mutex<SharedState>>,
}

const MENU_PATH: &str = "/StatusNotifierItem/menu";
const ITEM_OPEN_SHEET: i32 = 2;
const ITEM_QUIT: i32 = 4;
const ITEM_START: i32 = 5;
const ITEM_STOP: i32 = 6;
const ITEM_RESUME: i32 = 7;
const ITEM_FINISHING: i32 = 8;
const ITEM_COPY: i32 = 9;
const SEPARATOR_AFTER_RECORD: i32 = 10;
const SEPARATOR_AFTER_COPY: i32 = 11;
const SEPARATOR_BEFORE_QUIT: i32 = 12;

impl SharedState {
    fn record_item(&self) -> i32 {
        match self.state {
            SessionState::Idle => ITEM_START,
            SessionState::Listening => ITEM_STOP,
            SessionState::Paused => ITEM_RESUME,
            SessionState::Closing => ITEM_FINISHING,
        }
    }

    fn menu_items(&self) -> [i32; 7] {
        [
            self.record_item(),
            SEPARATOR_AFTER_RECORD,
            ITEM_COPY,
            SEPARATOR_AFTER_COPY,
            ITEM_OPEN_SHEET,
            SEPARATOR_BEFORE_QUIT,
            ITEM_QUIT,
        ]
    }

    fn item_props(&self, id: i32) -> ItemProps {
        use zbus::zvariant::Value;

        if matches!(
            id,
            SEPARATOR_AFTER_RECORD | SEPARATOR_AFTER_COPY | SEPARATOR_BEFORE_QUIT
        ) {
            return ItemProps::from([("type".to_owned(), Value::from("separator"))]);
        }

        let (label, enabled, icon) = match id {
            ITEM_START => (
                "Start recording",
                self.record_item() == id,
                Some("media-record-symbolic"),
            ),
            ITEM_STOP => (
                "Stop recording",
                self.record_item() == id,
                Some("media-playback-stop-symbolic"),
            ),
            ITEM_RESUME => (
                "Resume recording",
                self.record_item() == id,
                Some("media-playback-start-symbolic"),
            ),
            ITEM_FINISHING => ("Finishing transcription…", false, None),
            ITEM_COPY => ("Copy latest transcript", self.transcript_available, None),
            ITEM_OPEN_SHEET => ("Open Avoxado", true, None),
            ITEM_QUIT => ("Quit", true, None),
            _ => ("", false, None),
        };
        let mut props = ItemProps::from([
            ("type".to_owned(), Value::from("standard")),
            ("label".to_owned(), Value::from(label)),
            ("enabled".to_owned(), Value::from(enabled)),
        ]);
        if let Some(icon) = icon {
            props.insert("icon-name".to_owned(), Value::from(icon));
        }
        props
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl DbusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;

    /// The host is notified of changes when session or transcript state changes.
    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    /// Menu activation: `clicked` events carry the item id.
    fn event(&self, id: i32, event_id: &str, _data: zbus::zvariant::Value<'_>, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        let action = {
            let state = self.shared.lock().unwrap_or_else(|p| p.into_inner());
            // A stale Stop click must never become a Start after a session ends.
            match id {
                ITEM_START if state.record_item() == id => TrayAction::StartRecording,
                ITEM_STOP if state.record_item() == id => TrayAction::StopRecording,
                ITEM_RESUME if state.record_item() == id => TrayAction::ResumeRecording,
                ITEM_COPY if state.transcript_available => TrayAction::CopyLatestTranscript,
                ITEM_OPEN_SHEET => TrayAction::OpenSheet,
                ITEM_QUIT => TrayAction::Quit,
                _ => return,
            }
        };
        dispatch_action(&self.action_tx, &self.shared, action);
    }

    fn event_group(&self, events: Vec<(i32, String, zbus::zvariant::Value<'_>, u32)>) -> Vec<i32> {
        let mut unknown = Vec::new();
        for (id, event, data, timestamp) in events {
            if matches!(
                id,
                0 | ITEM_OPEN_SHEET | ITEM_QUIT | ITEM_START..=SEPARATOR_BEFORE_QUIT
            ) {
                self.event(id, &event, data, timestamp);
            } else {
                unknown.push(id);
            }
        }
        unknown
    }

    /// Layout: (revision, (id, properties, children)). Item ids are 0 for
    /// the root and 1.. for entries; recursion_depth 0 means "no children".
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> zbus::fdo::Result<(u32, MenuLayout)> {
        let state = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        let item_variant = |id: i32| {
            zbus::zvariant::Value::from((
                id,
                state.item_props(id),
                Vec::<zbus::zvariant::Value<'static>>::new(),
            ))
        };
        let mut children: Vec<zbus::zvariant::Value<'static>> = Vec::new();
        if parent_id == 0 && recursion_depth != 0 {
            children.extend(state.menu_items().into_iter().map(item_variant));
        }
        let props: ItemProps = if parent_id == 0 {
            std::collections::HashMap::new()
        } else {
            state.item_props(parent_id)
        };
        Ok((state.menu_revision, (parent_id, props, children)))
    }

    /// Batch properties for the requested ids (some hosts prefer this).
    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> zbus::fdo::Result<Vec<(i32, ItemProps)>> {
        let state = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        let current_items = state.menu_items();
        let ids = if ids.is_empty() {
            &current_items[..]
        } else {
            &ids
        };
        Ok(ids.iter().map(|&id| (id, state.item_props(id))).collect())
    }

    /// Batch equivalent of AboutToShow.
    fn about_to_show_group(&self, _ids: Vec<i32>) -> zbus::fdo::Result<(Vec<i32>, Vec<i32>)> {
        Ok((Vec::new(), Vec::new()))
    }
}

/// Handle to the running tray service.
pub struct TrayHandle {
    shared: Arc<Mutex<SharedState>>,
    connection: Arc<OnceLock<zbus::Connection>>,
    registered: Arc<AtomicBool>,
    _shutdown: Arc<()>,
}

impl TrayHandle {
    /// Publish changes to the recording row and copy availability.
    pub fn update_menu(&self, state: SessionState, transcript_available: bool) {
        let (revision, state_changed) = {
            let mut guard = self.shared.lock().unwrap_or_else(|p| p.into_inner());
            let state_changed = guard.state != state;
            if !state_changed && guard.transcript_available == transcript_available {
                return;
            }
            guard.state = state;
            guard.transcript_available = transcript_available;
            guard.menu_revision = guard.menu_revision.wrapping_add(1);
            (guard.menu_revision, state_changed)
        };
        if let Some(connection) = self.connection.get() {
            let sender = connection.clone();
            connection
                .executor()
                .spawn(
                    async move {
                        if let Ok(emitter) =
                            zbus::object_server::SignalEmitter::new(&sender, MENU_PATH)
                        {
                            let _ = DbusMenu::layout_updated(&emitter, revision, 0).await;
                        }
                        if state_changed {
                            for signal in ["NewIcon", "NewToolTip"] {
                                let _ = sender
                                    .emit_signal(
                                        None::<&str>,
                                        "/StatusNotifierItem",
                                        "org.kde.StatusNotifierItem",
                                        signal,
                                        &(),
                                    )
                                    .await;
                            }
                        }
                    },
                    "avoxado-tray-menu",
                )
                .detach();
        }
    }

    /// Update the active model name.
    pub fn update_model(&self, model: &str) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.model = model.to_owned();
        }
    }

    /// Wake the GUI immediately when the tray delivers an action.
    pub fn set_wake_callback(&self, wake: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut state) = self.shared.lock() {
            state.wake = Some(Arc::new(wake));
        }
    }

    /// Whether a desktop tray watcher accepted the restore menu.
    pub fn is_registered(&self) -> bool {
        self.registered.load(Ordering::Relaxed)
    }

    /// Show the desktop confirmation without delaying the window hide.
    pub fn notify_minimized(&self) {
        self.notify(
            "audio-input-microphone",
            "Avoxado is in the system tray",
            "Choose Open Avoxado from its tray menu to bring the window back.",
        );
    }

    /// Show a transient desktop notification. It leaves from a short-lived
    /// thread, so the caller never waits on D-Bus. `icon` is a freedesktop
    /// icon name.
    pub fn notify(&self, icon: &str, summary: &str, body: &str) {
        notify(icon, summary, body, TRAY_NOTIFY_TIMEOUT_MS);
    }
}

/// The tray's notification lifetime: short, because these are confirmations
/// ("now in the tray"), not things to read at leisure.
const TRAY_NOTIFY_TIMEOUT_MS: u32 = 3_000;

/// One transient desktop notification through `org.freedesktop.Notifications`,
/// from a short-lived thread so the caller never waits on D-Bus. Free-standing
/// on purpose: the notification service works even where no tray host does
/// (several GNOME setups), so front-ends raise session feedback through here
/// without holding a [`TrayHandle`]. `icon` is a freedesktop icon name,
/// `timeout_ms` the time before the notification is withdrawn again.
pub fn notify(icon: &str, summary: &str, body: &str, timeout_ms: u32) {
    // The thread outlives this call, so it needs its own copies.
    let (icon, summary, body) = (icon.to_owned(), summary.to_owned(), body.to_owned());
    let _ = std::thread::Builder::new()
        .name("avoxado-notification".to_owned())
        .spawn(move || {
            if let Err(error) =
                zbus::block_on(send_notification(&icon, &summary, &body, timeout_ms))
            {
                debug!(%error, "could not display tray notification");
            }
        });
}

/// Like [`notify`], but the notification body is clickable: `action_label`
/// names the default action, and `on_click` runs when the user activates
/// the notification before its timeout. The same short-lived thread owns
/// the whole lifecycle — notify, watch for the click, close — so the
/// caller never waits on D-Bus and the connection never outlives the
/// notification.
pub fn notify_clickable<F>(
    icon: &str,
    summary: &str,
    body: &str,
    timeout_ms: u32,
    action_label: &str,
    on_click: F,
) where
    F: FnOnce() + Send + 'static,
{
    // The thread outlives this call, so it needs its own copies.
    let (icon, summary, body, action_label) = (
        icon.to_owned(),
        summary.to_owned(),
        body.to_owned(),
        action_label.to_owned(),
    );
    let _ = std::thread::Builder::new()
        .name("avoxado-notification".to_owned())
        .spawn(move || {
            if let Err(error) = zbus::block_on(clickable_notification(
                &icon,
                &summary,
                &body,
                timeout_ms,
                &action_label,
                on_click,
            )) {
                debug!(%error, "could not display clickable notification");
            }
        });
}

/// The clickable lifecycle: `Notify` with a default action, a deadline-
/// bounded watch on `ActionInvoked` (filtered to this notification's id),
/// then `CloseNotification`. The deadline is enforced with a plain std
/// `poll_fn` over zbus's signal stream — no async runtime, no extra
/// dependencies; a dismissal without a click just waits out the timeout.
async fn clickable_notification(
    icon: &str,
    summary: &str,
    body: &str,
    timeout_ms: u32,
    action_label: &str,
    on_click: impl FnOnce(),
) -> zbus::Result<()> {
    use std::task::Poll;
    use zbus::export::futures_core::Stream;

    let conn = zbus::Connection::session().await?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await?;
    let timeout = i32::try_from(timeout_ms).unwrap_or(i32::MAX);
    let id: u32 = proxy
        .call(
            "Notify",
            &(
                "Avoxado",
                0u32,
                icon,
                summary,
                body,
                vec!["default", action_label],
                std::collections::HashMap::from([("transient", zbus::zvariant::Value::from(true))]),
                timeout,
            ),
        )
        .await?;
    // arg0-filtered, so notifications raised by other apps never click us.
    let id_key = id.to_string();
    let mut clicks = Box::pin(
        proxy
            .receive_signal_with_args("ActionInvoked", &[(0u8, id_key.as_str())])
            .await?,
    );
    let deadline = std::time::Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    let clicked = std::future::poll_fn(|cx| {
        if std::time::Instant::now() >= deadline {
            return Poll::Ready(None);
        }
        clicks.as_mut().poll_next(cx)
    })
    .await;
    let mut invoked = false;
    if let Some(message) = clicked
        && let Ok((notified, _)) = message.body().deserialize::<(u32, String)>()
    {
        invoked = notified == id;
    }
    let _ = proxy.call::<_, _, ()>("CloseNotification", &(id,)).await;
    if invoked {
        on_click();
    }
    Ok(())
}

/// One transient notification through `org.freedesktop.Notifications`,
/// closed again after its timeout because some servers keep their own.
async fn send_notification(
    icon: &str,
    summary: &str,
    body: &str,
    timeout_ms: u32,
) -> zbus::Result<()> {
    let conn = zbus::Connection::session().await?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await?;
    let id: u32 = proxy
        .call(
            "Notify",
            &(
                "Avoxado",
                0u32,
                icon,
                summary,
                body,
                Vec::<&str>::new(),
                std::collections::HashMap::from([("transient", zbus::zvariant::Value::from(true))]),
                // The spec's timeout is an i32; absurdly long values just
                // saturate at the maximum.
                i32::try_from(timeout_ms).unwrap_or(i32::MAX),
            ),
        )
        .await?;
    // Some desktop notification servers use their own expiry settings.
    std::thread::sleep(Duration::from_millis(u64::from(timeout_ms)));
    let _ = proxy.call::<_, _, ()>("CloseNotification", &(id,)).await;
    Ok(())
}

/// Start the system tray service on a background thread.
///
/// Connects to the D-Bus session bus, exports the `org.kde.StatusNotifierItem`
/// interface, and registers with `org.kde.StatusNotifierWatcher`.
pub fn spawn_tray(
    action_tx: Sender<TrayAction>,
    transcript_available: bool,
    icons: TrayIcons,
) -> avoxado_core::Result<TrayHandle> {
    let shared = Arc::new(Mutex::new(SharedState {
        transcript_available,
        icons,
        ..Default::default()
    }));
    let shared_clone = Arc::clone(&shared);
    let connection = Arc::new(OnceLock::new());
    let tray_connection = Arc::clone(&connection);
    let registered = Arc::new(AtomicBool::new(false));
    let tray_registered = Arc::clone(&registered);
    let shutdown = Arc::new(());

    std::thread::Builder::new()
        .name("avoxado-tray".to_owned())
        .spawn(move || {
            if let Err(e) = zbus::block_on(async move {
                let menu = DbusMenu {
                    action_tx: action_tx.clone(),
                    shared: Arc::clone(&shared_clone),
                };
                let item = StatusNotifierItem {
                    action_tx,
                    shared: shared_clone,
                };
                // The well-known name is held by the instance this process
                // hands off FROM (form-handoff children race the dying
                // parent's exit): without a retry the child's tray died
                // forever and the icon vanished after every pill/chassis
                // swap. Retry the build until the name frees up, mirroring
                // the control-socket rebind in serve_switchboard. Blocking
                // sleep is fine here: the connection does not exist yet,
                // so there is nothing to service on this thread.
                let mut attempt = 0u32;
                let conn = loop {
                    match zbus::connection::Builder::session()?
                        .name("org.kde.StatusNotifierItem-avoxado")?
                        .serve_at("/StatusNotifierItem", item.clone())?
                        .serve_at(MENU_PATH, menu.clone())?
                        .build()
                        .await
                    {
                        Ok(c) => break c,
                        Err(e) if attempt < 7 => {
                            debug!(error = %e, attempt, "tray bus name retry");
                            attempt += 1;
                            std::thread::sleep(std::time::Duration::from_millis(150));
                        }
                        Err(e) => return Err(e),
                    }
                };

                let _ = tray_connection.set(conn.clone());

                // Register with StatusNotifierWatcher if available. The
                // spec allows the argument to be a bus name or object
                // path; hosts differ on what they accept, and COSMIC's
                // watcher wants the well-known bus name.
                let watcher_proxy = zbus::Proxy::new(
                    &conn,
                    "org.kde.StatusNotifierWatcher",
                    "/StatusNotifierWatcher",
                    "org.kde.StatusNotifierWatcher",
                )
                .await;

                if let Ok(proxy) = watcher_proxy {
                    if proxy
                        .call::<_, _, ()>(
                            "RegisterStatusNotifierItem",
                            &("org.kde.StatusNotifierItem-avoxado"),
                        )
                        .await
                        .is_ok()
                    {
                        tray_registered.store(true, Ordering::Relaxed);
                    }
                }

                // Keep connection alive
                std::future::pending::<()>().await;
                Ok::<(), zbus::Error>(())
            }) {
                debug!(error = %e, "system tray D-Bus service stopped");
            }
        })
        .map_err(|e| avoxado_core::Error::Model(format!("failed to spawn tray thread: {e}")))?;

    Ok(TrayHandle {
        shared,
        connection,
        registered,
        _shutdown: shutdown,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn menu_groups_recording_copy_restore_and_quit() {
        let (tx, rx) = crossbeam_channel::bounded(4);
        let shared = Arc::new(Mutex::new(SharedState::default()));
        let menu = DbusMenu {
            action_tx: tx,
            shared: shared.clone(),
        };
        let items = menu.get_group_properties(Vec::new(), Vec::new()).unwrap();
        let labels = items
            .iter()
            .map(|(_, props)| {
                props
                    .get("label")
                    .map_or("---", |label| <&str>::try_from(label).unwrap())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                "Start recording",
                "---",
                "Copy latest transcript",
                "---",
                "Open Avoxado",
                "---",
                "Quit"
            ]
        );
        let click = |id| menu.event(id, "clicked", zbus::zvariant::Value::from(false), 0);
        click(ITEM_COPY);
        click(ITEM_STOP);
        assert!(rx.is_empty());
        click(ITEM_START);
        assert_eq!(rx.try_recv(), Ok(TrayAction::StartRecording));

        shared.lock().unwrap().state = SessionState::Listening;
        assert_eq!(shared.lock().unwrap().menu_items()[0], ITEM_STOP);
        click(ITEM_START);
        click(ITEM_STOP);
        assert_eq!(rx.try_recv(), Ok(TrayAction::StopRecording));
        assert!(rx.is_empty());

        shared.lock().unwrap().state = SessionState::Paused;
        click(ITEM_RESUME);
        assert_eq!(rx.try_recv(), Ok(TrayAction::ResumeRecording));

        let mut state = shared.lock().unwrap();
        state.state = SessionState::Closing;
        assert_eq!(state.menu_items()[0], ITEM_FINISHING);
        assert!(!bool::try_from(&state.item_props(ITEM_FINISHING)["enabled"]).unwrap());
        state.transcript_available = true;
        drop(state);
        click(ITEM_COPY);
        assert_eq!(rx.try_recv(), Ok(TrayAction::CopyLatestTranscript));
    }

    #[test]
    fn shared_state_defaults_to_idle() {
        let state = SharedState::default();
        assert_eq!(state.state, SessionState::Idle);
        assert!(state.model.is_empty());
    }

    #[test]
    fn item_properties_reflect_session_state() {
        let (tx, rx) = crossbeam_channel::bounded(4);
        let shared = Arc::new(Mutex::new(SharedState::default()));
        let item = StatusNotifierItem {
            action_tx: tx,
            shared: shared.clone(),
        };

        assert_eq!(item.category(), "ApplicationStatus");
        assert_eq!(item.id(), "avoxado");
        assert_eq!(item.title(), "Avoxado");
        assert_eq!(item.status(), "Active");
        assert!(item.item_is_menu());

        // Action routing
        item.activate(0, 0);
        assert_eq!(rx.try_recv(), Ok(TrayAction::OpenSheet));

        item.secondary_activate(0, 0);
        assert_eq!(rx.try_recv(), Ok(TrayAction::TogglePill));

        item.context_menu(0, 0);
        assert_eq!(rx.try_recv(), Ok(TrayAction::OpenSheet));
    }

    #[test]
    fn the_tray_serves_the_owners_art_per_session_state() {
        let (tx, _rx) = crossbeam_channel::bounded(4);
        let shared = Arc::new(Mutex::new(SharedState {
            icons: TrayIcons::new((4, 4, vec![1]), (4, 4, vec![2]), (4, 4, vec![3])),
            ..Default::default()
        }));
        let item = StatusNotifierItem {
            action_tx: tx,
            shared: shared.clone(),
        };

        // The mark is ours: the name resolves to the installed hicolor
        // icon, and the pixmap backs it up for pixmap-preferring hosts.
        assert_eq!(item.icon_name(), "avoxado");

        let pixmap = |()| item.icon_pixmap();
        pixmap(());
        let first = item.icon_pixmap();
        assert_eq!(first.0, 4);
        assert_eq!(first.1, 4);
        assert_eq!(first.2[0], 1, "idle shows the bare mark");

        shared.lock().unwrap().state = SessionState::Listening;
        assert_eq!(item.icon_pixmap().2[0], 2, "listening is tinted");

        shared.lock().unwrap().state = SessionState::Paused;
        assert_eq!(item.icon_pixmap().2[0], 3, "paused is tinted");

        shared.lock().unwrap().state = SessionState::Closing;
        assert_eq!(item.icon_pixmap().2[0], 1, "closing shows the bare mark");

        // The tooltip carries the same art for hosts that render it.
        let tooltip = item.tooltip();
        assert_eq!(tooltip.1.len(), 1);
        assert_eq!(tooltip.1[0].2[0], 1);

        // The placeholder default renders as nothing until real art arrives.
        let (w, h, data) = TrayIcons::default().for_state(SessionState::Idle).clone();
        assert_eq!((w, h), (1, 1));
        assert_eq!(data, vec![0, 0, 0, 0]);
    }

    #[test]
    fn tray_handle_updates_shared_state() {
        let shared = Arc::new(Mutex::new(SharedState::default()));
        let handle = TrayHandle {
            shared: shared.clone(),
            connection: Arc::new(OnceLock::new()),
            registered: Arc::new(AtomicBool::new(false)),
            _shutdown: Arc::new(()),
        };

        handle.update_menu(SessionState::Listening, true);
        assert_eq!(shared.lock().unwrap().state, SessionState::Listening);
        assert!(shared.lock().unwrap().transcript_available);
        assert_eq!(shared.lock().unwrap().menu_revision, 2);

        handle.update_model("whisper-base-en");
        assert_eq!(shared.lock().unwrap().model, "whisper-base-en");
    }
}
