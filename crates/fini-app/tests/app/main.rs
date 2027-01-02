//! fini-app's integration tests, one binary: each file was its own test
//! binary linking gpui, which made CI's test step mostly linking. Tests that
//! set process-wide state (google_client_file.rs) or time real delays under
//! load (inbox.rs, search.rs) stay separate binaries, and so do the tests that
//! hold wall-clock time to a budget (timed.rs).

mod account_remove;
mod accounts;
mod activity;
mod attachments;
mod calendar_detail;
mod calendar_view;
mod calendar_month;
mod calendar_week;
mod arrive;
mod cannot_show;
mod compose;
mod compose_ui;
mod dialog_keys;
mod draft_newest;
mod draft_rows;
mod drawing;
mod failed_downloads;
mod invites;
mod reminders;
mod scratch;
mod set_aside;
mod settings_damaged;
mod keymap;
mod launch;
mod links;
mod menus;
mod nav_unread;
mod offered;
mod outbox_beside;
mod outbox_file;
mod parity;
mod pixels;
mod privacy;
mod remote_pictures;
mod press_sends;
mod quit;
mod quit_done;
mod reopen;
mod find;
mod reader;
mod search_live;
mod search_ui;
mod search_ux;
mod selection;
mod sender_lines;
mod settings_calendar;
mod settings_ui;
mod settings;
mod shell;
mod small_commands;
mod start_again;
mod sweep;
mod text_rendering;
mod text_keys;
mod theme;
mod ui;
mod usr;
mod window;
