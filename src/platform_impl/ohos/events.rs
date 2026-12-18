//! Platform events without a cross-platform winit equivalent.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex};

static PENDING: AtomicBool = AtomicBool::new(false);
static SUBSCRIBERS: Mutex<Vec<mpsc::Sender<PlatformEvent>>> = Mutex::new(Vec::new());

pub(crate) fn take_pending() -> bool {
    PENDING.swap(false, Ordering::AcqRel)
}

/// Events emitted by OpenHarmony host abilities and plugins.
#[derive(Clone, Debug)]
pub enum PlatformEvent {
    /// Launch/deep-link data, including notification response parameters.
    Want { uri: String, parameters: Vec<openharmony_ability::WantParameterEntry> },
    #[cfg(feature = "extended-plugins")]
    Menu { id: String },
    #[cfg(feature = "extended-plugins")]
    MenuOpened { window_id: String },
    #[cfg(feature = "extended-plugins")]
    SystemState(super::plugins::system_state::SystemStateChangedEvent),
    #[cfg(feature = "extended-plugins")]
    ScreenReader(bool),
}

/// Drain this receiver during the application's next UI update.
pub fn subscribe() -> mpsc::Receiver<PlatformEvent> {
    let (tx, rx) = mpsc::channel();
    SUBSCRIBERS.lock().unwrap().push(tx);
    rx
}

pub(crate) fn emit(event: PlatformEvent) -> bool {
    let mut subscribers = SUBSCRIBERS.lock().unwrap();
    subscribers.retain(|tx| tx.send(event.clone()).is_ok());
    let delivered = !subscribers.is_empty();
    if delivered {
        PENDING.store(true, Ordering::Release);
    }
    delivered
}

#[cfg(feature = "extended-plugins")]
pub(crate) fn register_plugins(
    app: &openharmony_ability::OpenHarmonyApp,
) -> openharmony_ability::napi_ohos::Result<()> {
    use std::sync::OnceLock;

    use super::plugins::accessibility::AccessibilityClient;
    use super::plugins::menu::{self, MenuClickEvent, MenuClient};
    use super::plugins::system_state::{SystemStateChangedEvent, SystemStateClient};
    struct Senders {
        menu_tx: crossbeam_channel::Sender<MenuClickEvent>,
        open_tx: crossbeam_channel::Sender<menu::MenuOpenEvent>,
        state_tx: crossbeam_channel::Sender<SystemStateChangedEvent>,
    }
    static SENDERS: OnceLock<Senders> = OnceLock::new();
    let senders = SENDERS.get_or_init(|| {
        let (menu_tx, menu_rx) = crossbeam_channel::unbounded();
        let (open_tx, open_rx) = crossbeam_channel::unbounded();
        let (state_tx, state_rx) = crossbeam_channel::unbounded();
        let wake = super::frame::main_wake(app);
        // These plugin callbacks run on ArkTS's thread. Receive elsewhere and wake
        // the event loop; never synchronously invoke UI or a bridge in a callback.
        std::thread::Builder::new()
            .name("ohos-platform-events".into())
            .spawn(move || loop {
                let event = crossbeam_channel::select! {
                    recv(menu_rx) -> value => value.ok().map(|MenuClickEvent { menu_id, .. }| PlatformEvent::Menu { id: menu_id }),
                    recv(open_rx) -> value => value.ok().map(|event: menu::MenuOpenEvent| PlatformEvent::MenuOpened { window_id: event.window_id }),
                    recv(state_rx) -> value => value.ok().map(PlatformEvent::SystemState),
                };
                let Some(event) = event else { break };
                if emit(event) {
                    wake.notify();
                }
            })
            .expect("create OHOS platform event thread");
        Senders { menu_tx, open_tx, state_tx }
    });
    let menu_client = MenuClient::new(app)?;
    menu_client.set_click_sender(Some(senders.menu_tx.clone()))?;
    menu_client.set_open_sender(Some(senders.open_tx.clone()))?;
    SystemStateClient::new(app)?.set_state_event_sender(Some(senders.state_tx.clone()))?;
    let wake = super::frame::main_wake(app);
    let app = app.clone();
    super::task::spawn(async move {
        let result = async {
            let client = AccessibilityClient::new(&app)?;
            client
                .subscribe_state_change(move |enabled| {
                    if emit(PlatformEvent::ScreenReader(enabled)) {
                        wake.notify();
                    }
                })
                .await
        }
        .await;
        if let Err(error) = result {
            tracing::warn!("OHOS screen reader subscription: {error}");
        }
    });
    Ok(())
}
