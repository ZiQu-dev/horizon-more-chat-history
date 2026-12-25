//! Chat Memory and History. The saving of the chat is in the `[[native.mixin]]` rows of
//! `horizon-mod.toml` and their helpers in `src/mixins/`. This file adds the settings page
//! (Options > Mods) and the message sound.
use mod_api::{
    ChatHistoryCapacityEvent, ClientChatReceivedEvent, ClientHost, ClientPlayerLoggingInEvent,
    ClientTickPostEvent, ConfigPath, Flow, Hooks, Registrar, RegistrationContext,
    SettingChangedEvent, SettingSpec, SoundPlay, Text,
};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

const CAPACITY: u32 = 16_384;
const ID: &str = "more_chat_history";
/// The settings the mixins read: the mixin helpers run inside the game's own crate and cannot
/// call the host, so the values go through this file in the mod's data folder.
const SHARED: &str = "settings.txt";
/// The one saved chat of every world and server, in the game folder.
const SHARED_LOG: &str = "chat_history.log";
/// The line that asks `src/mixins/saved_chat.rs` to restore the saved chat; it is never shown.
const RESTORE_TRIGGER: &str = "\u{1}more_chat_history:restore";
/// Ticks since start before asking: restored lines are drawn like new ones for the first 200.
const RESTORE_AFTER: u32 = 220;
/// The least time between two message clicks, so a burst of lines does not rattle.
const SOUND_GAP: Duration = Duration::from_millis(150);

#[derive(Default)]
struct Mod {
    shared: Mutex<String>,
    ticks: AtomicU32,
    /// A world was joined and the restore not yet asked for.
    restore_pending: AtomicBool,
    last_sound: Mutex<Option<Instant>>,
}

impl Mod {
    /// Writes what the mixins need when it changed: whether to save, the size limit, the file.
    fn share(&self, host: &dyn ClientHost) {
        let file = if host.setting_bool("per_server").unwrap_or(false) {
            // Between worlds there is no server to name: the last one's file stays.
            let Some(server) = host.client_session().client_server() else {
                return;
            };
            separate_file(server.save_folder.as_deref(), server.address.as_deref())
        } else {
            SHARED_LOG.to_owned()
        };
        let save = host.setting_bool("save_history").unwrap_or(true);
        let mib = host.setting_f64("max_file_mib").unwrap_or(4.0).round() as u64;
        let text = format!("save_history={save}\nmax_file_mib={mib}\nfile={file}\n");
        let Ok(mut last) = self.shared.lock() else {
            return;
        };
        if *last != text
            && let Ok(path) = ConfigPath::new(SHARED)
            && host.data_files().write(&path, text.as_bytes()).is_ok()
        {
            *last = text;
        }
    }

    /// Whether the last click is long enough ago; notes this one when it is.
    fn sound_due(&self) -> bool {
        let Ok(mut last) = self.last_sound.lock() else {
            return false;
        };
        let due = last.is_none_or(|at| at.elapsed() >= SOUND_GAP);
        if due {
            *last = Some(Instant::now());
        }
        due
    }
}

/// The saved chat of one world (`save_folder`) or server (`address`), in the game folder. The
/// readable part is cut to plain characters, so a hash of the whole name keeps two apart.
fn separate_file(save_folder: Option<&str>, address: Option<&str>) -> String {
    let (kind, name) = match (save_folder, address) {
        (Some(folder), _) => ("world", folder.to_owned()),
        (None, Some(address)) => ("server", address.to_lowercase()),
        (None, None) => ("other", String::new()),
    };
    let plain: String = name
        .chars()
        .take(40)
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' })
        .collect();
    // FNV-1a: the same in every build, unlike the standard library's hasher.
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("chat_history/{kind}-{plain}-{hash:016x}.log")
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let p = "more_chat_history.setting.";
        for spec in [
            SettingSpec::toggle("save_history", format!("{p}save_history"), true)
                .tooltip(format!("{p}save_history.tooltip")),
            SettingSpec::range(
                "max_file_mib",
                format!("{p}max_file_mib"),
                1.0,
                64.0,
                1.0,
                4.0,
            )
            .tooltip(format!("{p}max_file_mib.tooltip")),
            SettingSpec::toggle("per_server", format!("{p}per_server"), false)
                .tooltip(format!("{p}per_server.tooltip")),
            SettingSpec::toggle("sound", format!("{p}sound"), true)
                .tooltip(format!("{p}sound.tooltip")),
            SettingSpec::range("sound_volume", format!("{p}sound_volume"), 0.0, 1.0, 0.05, 0.6)
                .tooltip(format!("{p}sound_volume.tooltip")),
            SettingSpec::toggle("sound_own", format!("{p}sound_own"), false)
                .tooltip(format!("{p}sound_own.tooltip")),
            SettingSpec::toggle("sound_system", format!("{p}sound_system"), false)
                .tooltip(format!("{p}sound_system.tooltip")),
        ] {
            let _ = r.register_setting(spec);
        }
    }

    /// 16384 messages, wrapped lines and sent messages each, through the game's own policy.
    fn chat_history_capacity(&self, _: &dyn ClientHost, _: &mut ChatHistoryCapacityEvent) -> Option<u32> {
        Some(CAPACITY)
    }

    fn client_player_logging_in(&self, host: &mut dyn ClientHost, _: &mut ClientPlayerLoggingInEvent) {
        // Before the first message: it already goes to this server's file.
        self.share(&*host);
        self.restore_pending.store(true, Ordering::Relaxed);
    }

    /// The saved chat comes back on every join (the game clears the chat then), without waiting
    /// for a message.
    fn client_tick_post(&self, host: &mut dyn ClientHost, _: &mut ClientTickPostEvent) {
        let ticks = self.ticks.load(Ordering::Relaxed);
        if ticks < RESTORE_AFTER {
            self.ticks.store(ticks + 1, Ordering::Relaxed);
        } else if self.restore_pending.load(Ordering::Relaxed) && host.local_player().is_some() {
            self.restore_pending.store(false, Ordering::Relaxed);
            self.share(&*host);
            let _ = host.chat_line(Text::literal(RESTORE_TRIGGER));
        }
    }

    fn setting_changed(&self, host: &mut dyn ClientHost, _: &mut SettingChangedEvent<'_>) {
        self.share(&*host);
    }

    fn client_chat_received(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ClientChatReceivedEvent<'_>,
    ) -> Flow {
        self.share(&*host);
        if event.overlay || !host.setting_bool("sound").unwrap_or(true) {
            return Flow::Continue;
        }
        let wanted = if event.system {
            host.setting_bool("sound_system").unwrap_or(false)
        } else {
            let own = host.local_player().is_some_and(|p| p.uuid() == event.sender);
            !own || host.setting_bool("sound_own").unwrap_or(false)
        };
        if wanted && self.sound_due() {
            let volume = host.setting_f64("sound_volume").unwrap_or(0.6) as f32;
            // One event with six sounds: the engine picks one at random.
            host.play_local_sound(
                &SoundPlay::ui(&format!("{ID}:message")).with_volume(volume),
                0,
            );
        }
        Flow::Continue
    }
}
