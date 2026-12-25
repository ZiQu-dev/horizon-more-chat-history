// SPDX-License-Identifier: LGPL-3.0-or-later
// Copyright (c) Ludovic Marie, the Horizon Team and its contributors, for the function body copied from Horizon
// (crates/horizon-client-render/src/chat.rs). Changes (c) 2026 Mateusz Korniak. See LICENSE-LGPL-3.0.txt.
// Chat::push_message as in Horizon ee172b7, plus the saving and restoring of the chat. How many
// messages are kept is the `chat_history_capacity` hook's answer (src/lib.rs).
fn more_chat_history_messages(
    chat: &mut Chat,
    font: &crate::font::Font,
    message: &Message,
    focused: bool,
) -> ::core::ops::ControlFlow<()> {
    // The original body follows a Break, so the message is cloned, not moved.
    let mut message = message.clone();
    let next_key = chat.next_key.take();
    if !chat.abilities.shows(message.source) {
        return ::core::ops::ControlFlow::Break(());
    }
    if message.key.is_none() {
        message.key = next_key;
    }
    let plain = message.content.plain();
    let capacity = chat.history_capacity();
    // The line src/lib.rs adds after joining a world: it asks for the restore and is never shown,
    // saved or logged. The text must match `RESTORE_TRIGGER` there.
    let trigger = plain == "\u{1}more_chat_history:restore";
    // Chat kept between sessions: one line per message, as `hour<TAB>minute<TAB>text`. Colours and
    // click events are not kept, only the text. The game clears the chat on every join; the
    // trigger then puts the saved messages below the ones that came in since.
    // SAVED: messages saved since the chat was last empty, which are still on screen.
    static SAVED: ::core::sync::atomic::AtomicUsize = ::core::sync::atomic::AtomicUsize::new(0);
    // CLEARED: the chat was empty since the last restore, so restoring repeats nothing.
    static CLEARED: ::core::sync::atomic::AtomicBool = ::core::sync::atomic::AtomicBool::new(false);
    // Single player runs a second Chat on the "Server thread" that nobody sees and that gets the
    // same messages: only the window's own, on the main thread, keeps and restores the history.
    let game_dir = chat
        .history_file
        .as_ref()
        .filter(|_| std::thread::current().name() == Some("main"))
        .and_then(|file| file.parent())
        .map(|dir| dir.to_path_buf());
    if game_dir.is_some() && chat.messages.is_empty() {
        SAVED.store(0, ::core::sync::atomic::Ordering::Relaxed);
        CLEARED.store(true, ::core::sync::atomic::Ordering::Relaxed);
    }
    // The settings page's values (Options > Mods) as the mod's hooks write them to
    // `horizon-mod-data/more_chat_history/settings.txt`: `save_history=false` turns the saving
    // and restoring off, `max_file_mib` caps the log (only its newest part is read and kept).
    // `file` is the log, in the game folder. Defaults until the file exists. Read for each
    // message: it is three short lines.
    let (mut save, mut mib, mut name) = (true, 4u64, "chat_history.log".to_owned());
    if let Some(dir) = &game_dir
        && let Ok(text) = std::fs::read_to_string(
            dir.join("horizon-mod-data/more_chat_history/settings.txt"),
        )
    {
        for line in text.lines() {
            match line.split_once('=') {
                Some(("save_history", v)) => save = v.trim() != "false",
                Some(("max_file_mib", v)) => mib = v.trim().parse().unwrap_or(4).clamp(1, 256),
                Some(("file", v)) => name = v.trim().to_owned(),
                _ => {}
            }
        }
    }
    let cap = mib * 1024 * 1024;
    let log_path = game_dir.filter(|_| save).map(|dir| dir.join(name));
    if let Some(path) = &log_path
        && trigger
        && CLEARED.swap(false, ::core::sync::atomic::Ordering::Relaxed)
        && let Ok(mut file) = std::fs::File::open(path)
    {
        // Only the last `cap` bytes: a log that grew large is never read whole.
        use std::io::{Read, Seek};
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        let start = len.saturating_sub(cap);
        let mut bytes = Vec::new();
        let _ = file.seek(std::io::SeekFrom::Start(start));
        let _ = file.take(cap).read_to_end(&mut bytes);
        let mut raw = String::from_utf8_lossy(&bytes).into_owned();
        if start > 0 {
            // The first line is cut in the middle.
            raw = raw.split_once('\n').map(|(_, rest)| rest.to_owned()).unwrap_or_default();
        }
        let all: Vec<&str> = raw.lines().collect();
        let keep = all.len().saturating_sub(SAVED.load(::core::sync::atomic::Ordering::Relaxed));
        let from = keep.saturating_sub(capacity);
        let mut earlier: Vec<Message> = Vec::new();
        for entry in all[from..keep].iter().rev() {
            let mut parts = entry.splitn(3, '\t');
            let (Some(h), Some(m), Some(text)) = (parts.next(), parts.next(), parts.next()) else {
                continue;
            };
            let (Ok(h), Ok(m)) = (h.parse::<u8>(), m.parse::<u8>()) else {
                continue;
            };
            let mut plain_text = String::new();
            let mut chars = text.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    match chars.next() {
                        Some('n') => plain_text.push('\n'),
                        Some(other) => plain_text.push(other),
                        None => {}
                    }
                } else {
                    plain_text.push(c);
                }
            }
            earlier.push(Message {
                added: 0,
                time: (h, m),
                repeats: 1,
                wrapped: 0,
                content: Text::literal(plain_text).with_color(text::GRAY),
                tag: None,
                source: ChatSource::Player,
                signature: None,
                key: None,
            });
        }
        if let Some(newest) = earlier.first().map(|message| message.time) {
            // Newest first, like the list: the divider is newer than everything it separates, and
            // takes the newest restored time (the chat timestamps option would show 00:00).
            earlier.insert(
                0,
                Message {
                    added: 0,
                    time: newest,
                    repeats: 1,
                    wrapped: 0,
                    content: Text::translate_with_fallback(
                        "more_chat_history.earlier",
                        "--- earlier chat ---",
                        &[],
                    )
                    .with_color(text::DARK_GRAY),
                    tag: None,
                    source: ChatSource::Client,
                    signature: None,
                    key: None,
                },
            );
            for mut old in earlier {
                // The lists are full: anything older would only push newer lines out.
                if chat.messages.len() >= capacity || chat.lines.len() >= capacity {
                    break;
                }
                // add_lines puts lines at the front and drops from the back when the list is
                // full, which is where the restored ones sit: wrap into an empty list, and
                // append only a message that fits whole, so an older one never evicts a newer one.
                let newer = std::mem::take(&mut chat.lines);
                let count = chat.add_lines(font, &old, false);
                let block = std::mem::replace(&mut chat.lines, newer);
                if chat.lines.len() + block.len() > capacity || count > block.len() {
                    break;
                }
                chat.lines.extend(block);
                old.wrapped = count;
                chat.messages.push_back(old);
            }
        }
    }
    if trigger {
        return ::core::ops::ControlFlow::Break(());
    }
    chat.record_receipt(plain.clone());
    message.time = chat.now();
    if let Some(path) = &log_path {
        use std::io::Write;
        let (h, m) = message.time;
        // A message of tens of thousands of lines is not worth keeping whole.
        let text = plain
            .chars()
            .take(8192)
            .collect::<String>()
            .replace('\\', "\\\\")
            .replace('\n', "\\n");
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            if writeln!(file, "{h}\t{m}\t{text}").is_ok() {
                SAVED.fetch_add(1, ::core::sync::atomic::Ordering::Relaxed);
            }
        }
        // The log must not grow without limit, neither from a chat-spamming server nor over many
        // short sessions: on the first saved message after a join and then every 256, a log over twice
        // the cap is cut to its newest `cap` bytes (whole lines).
        let saved = SAVED.load(::core::sync::atomic::Ordering::Relaxed);
        if (saved == 1 || saved % 256 == 0)
            && let Ok(meta) = std::fs::metadata(path)
            && meta.len() > cap * 2
            && let Ok(mut file) = std::fs::File::open(path)
        {
            use std::io::{Read, Seek};
            let mut bytes = Vec::new();
            let _ = file.seek(std::io::SeekFrom::Start(meta.len() - cap));
            let _ = file.take(cap).read_to_end(&mut bytes);
            let raw = String::from_utf8_lossy(&bytes).into_owned();
            if let Some((_, rest)) = raw.split_once('\n') {
                // Replace in one step: a crash mid-write must not cost the history.
                let partial = path.with_extension("log.tmp");
                if std::fs::write(&partial, rest).is_ok() {
                    let _ = std::fs::rename(&partial, path);
                }
            }
        }
    }
    if chat.qol.compact
        && let Some(last) = chat.messages.front()
        && repeats(last, &message)
    {
        let mut last = chat.messages.pop_front().unwrap();
        let shown = last.wrapped.min(chat.lines.len());
        chat.lines.drain(..shown);
        let (scroll, new_since_scroll) = (chat.scroll, chat.new_since_scroll);
        last.repeats += 1;
        last.added = message.added;
        last.time = message.time;
        last.wrapped = chat.add_lines(font, &last, focused);
        if scroll > 0 {
            chat.scroll = scroll;
            chat.new_since_scroll = new_since_scroll;
            chat.scroll_by(last.wrapped as i32 - shown as i32, focused);
        }
        chat.messages.push_front(last);
        return ::core::ops::ControlFlow::Break(());
    }
    message.wrapped = chat.add_lines(font, &message, focused);
    if chat.messages.len() == capacity {
        chat.messages.pop_back();
    }
    chat.messages.push_front(message);
    ::core::ops::ControlFlow::Break(())
}
