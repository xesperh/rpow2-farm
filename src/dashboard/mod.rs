//! Live TUI dashboard powered by ratatui + crossterm.
//!
//! Layout (full-screen):
//!
//! ```text
//! +---- rpow2-farm v0.2.0 \u2014 mining: 3 workers, Zen 4 SHA-NI ----------------+
//! |  active 47/50    pending 1   expired 2   dead 0                        |
//! |  total mints 1,284   total balance 1,284   recent rate 12.4 mints/min  |
//! +------------------------------------------------------------------------+
//! | EMAIL                       STATUS    BALANCE  MINTED  LAST MINT  ERR  |
//! | aaaa@yourdomain.com         ACTIVE       12       12   2s ago     -   |
//! | bbbb@yourdomain.com         ACTIVE        0        0   -          -   |
//! | cccc@yourdomain.com         EXPIRED       3        3   45m ago    401 |
//! | ...                                                                    |
//! +------------------------------------------------------------------------+
//! | [LOG]                                                                  |
//! |  21:04:32 INFO  registered new account: dddd@yourdomain.com            |
//! |  21:04:35 INFO  aaaa@... mint nonce=12345 elapsed=21ms                 |
//! |  ...                                                                   |
//! +------------------------------------------------------------------------+
//! |  [q] quit   [r] force replenish (TODO)   [tab] cycle sort              |
//! +------------------------------------------------------------------------+
//! ```
//!
//! On non-TTY environments (e.g. piped to file) the dashboard refuses
//! to start and we fall back to plain stdout logging in `main.rs`.

pub mod events;

use std::collections::HashMap;
use std::io::{self, IsTerminal, Stdout};
use std::time::Duration;

use chrono::{DateTime, Utc};
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    prelude::Stylize,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Paragraph, Row, Table},
    Frame, Terminal,
};
use tokio::sync::broadcast;
use tracing::warn;

use crate::account::{AccountStatus, StateStore};

pub use events::{DashBus, DashEvent, LogLevel};

/// Per-account UI state aggregated from event stream.
#[derive(Clone, Default, Debug)]
struct AccountRow {
    email: String,
    status: AccountStatus,
    balance: u64,
    minted_total: u64,
    last_mint_at: Option<DateTime<Utc>>,
    last_mint_elapsed_ms: Option<u128>,
    last_error: Option<String>,
}

#[derive(Clone, Default)]
struct Aggregate {
    active: usize,
    pending: usize,
    expired: usize,
    dead: usize,
    total_mints: u64,
    total_balance: u64,
}

struct UiState {
    accounts: HashMap<String, AccountRow>,
    aggregate: Aggregate,
    log_lines: Vec<(DateTime<Utc>, LogLevel, String)>,
    log_capacity: usize,
    started_at: DateTime<Utc>,
    mints_in_window: Vec<DateTime<Utc>>, // for rate calc
}

impl UiState {
    fn new() -> Self {
        Self {
            accounts: HashMap::new(),
            aggregate: Aggregate::default(),
            log_lines: Vec::with_capacity(200),
            log_capacity: 200,
            started_at: Utc::now(),
            mints_in_window: Vec::with_capacity(2048),
        }
    }

    fn ingest(&mut self, ev: DashEvent) {
        match ev {
            DashEvent::AccountStateChanged {
                email,
                status,
                balance,
                minted_total,
                last_error,
                ..
            } => {
                let row = self.accounts.entry(email.clone()).or_insert_with(|| AccountRow {
                    email: email.clone(),
                    status,
                    ..Default::default()
                });
                row.status = status;
                if balance > 0 {
                    row.balance = balance;
                }
                if minted_total > 0 {
                    row.minted_total = minted_total;
                }
                row.last_error = last_error;
            }
            DashEvent::MintCompleted {
                email,
                elapsed_ms,
                balance_after,
                minted_total,
                timestamp,
                ..
            } => {
                let row = self
                    .accounts
                    .entry(email.clone())
                    .or_insert_with(|| AccountRow {
                        email,
                        status: AccountStatus::Active,
                        ..Default::default()
                    });
                row.balance = balance_after;
                row.minted_total = minted_total;
                row.last_mint_at = Some(timestamp);
                row.last_mint_elapsed_ms = Some(elapsed_ms);
                row.last_error = None;
                self.mints_in_window.push(timestamp);
                // Keep last 60 minutes of timestamps for rate calc.
                let cutoff = Utc::now() - chrono::Duration::seconds(60);
                self.mints_in_window.retain(|t| *t >= cutoff);
            }
            DashEvent::Pooled { email, amount, .. } => {
                if let Some(row) = self.accounts.get_mut(&email) {
                    row.balance = row.balance.saturating_sub(amount);
                }
            }
            DashEvent::Aggregate {
                active_accounts,
                pending_accounts,
                expired_accounts,
                dead_accounts,
                total_mints,
                total_balance,
                ..
            } => {
                self.aggregate = Aggregate {
                    active: active_accounts,
                    pending: pending_accounts,
                    expired: expired_accounts,
                    dead: dead_accounts,
                    total_mints,
                    total_balance,
                };
            }
            DashEvent::Log {
                level,
                message,
                timestamp,
            } => {
                if self.log_lines.len() >= self.log_capacity {
                    self.log_lines.remove(0);
                }
                self.log_lines.push((timestamp, level, message));
            }
            DashEvent::DifficultyObserved { .. } => {
                // Notifier-only event; dashboard does not surface it currently.
            }
        }
    }

    fn mints_per_minute(&self) -> f64 {
        // Count last 60 seconds, multiply to get per-minute (already
        // 60 s window).
        self.mints_in_window.len() as f64
    }
}

/// Event loop that owns the terminal. Returns when user presses 'q'
/// or shutdown_rx fires. Caller passes a pre-attached broadcast
/// receiver so we don't lose seed events that fired before this
/// task spawned.
pub async fn run(
    rx: broadcast::Receiver<DashEvent>,
    refresh_rate: Duration,
    shutdown_tx: broadcast::Sender<()>,
) -> io::Result<()> {
    if !io::stdout().is_terminal() {
        warn!("stdout is not a tty; dashboard disabled");
        return Ok(());
    }

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    crossterm::execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut state = UiState::new();
    let mut rx = rx;

    let result = run_inner(&mut terminal, &mut state, &mut rx, refresh_rate, &shutdown_tx).await;

    disable_raw_mode().ok();
    crossterm::execute!(terminal.backend_mut(), LeaveAlternateScreen).ok();
    terminal.show_cursor().ok();
    result
}

async fn run_inner(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    state: &mut UiState,
    rx: &mut broadcast::Receiver<DashEvent>,
    refresh_rate: Duration,
    shutdown_tx: &broadcast::Sender<()>,
) -> io::Result<()> {
    let mut tick = tokio::time::interval(refresh_rate);
    let mut shutdown_rx = shutdown_tx.subscribe();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                // Drain any pending events without blocking.
                while let Ok(ev) = rx.try_recv() {
                    state.ingest(ev);
                }
                // Poll keypress non-blocking.
                if event::poll(Duration::from_millis(0))? {
                    if let Event::Key(k) = event::read()? {
                        if k.kind == KeyEventKind::Press {
                            match k.code {
                                KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                                    let _ = shutdown_tx.send(());
                                    return Ok(());
                                }
                                _ => {}
                            }
                        }
                    }
                }
                terminal.draw(|f| draw(f, state))?;
            }
            _ = shutdown_rx.recv() => {
                return Ok(());
            }
        }
    }
}

fn draw(f: &mut Frame, state: &UiState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),  // header
            Constraint::Min(8),     // table
            Constraint::Length(8),  // log
            Constraint::Length(1),  // hint
        ])
        .split(f.area());

    draw_header(f, chunks[0], state);
    draw_table(f, chunks[1], state);
    draw_log(f, chunks[2], state);
    draw_hint(f, chunks[3]);
}

fn draw_header(f: &mut Frame, area: ratatui::layout::Rect, state: &UiState) {
    let title = format!(
        " rpow2-farm v{} \u{2014} uptime {} ",
        env!("CARGO_PKG_VERSION"),
        format_duration_compact(Utc::now() - state.started_at),
    );
    let line1 = Line::from(vec![
        Span::styled("ACTIVE ", Style::default().fg(Color::Green)),
        Span::raw(format!("{:>4} ", state.aggregate.active)),
        Span::styled("PENDING ", Style::default().fg(Color::Yellow)),
        Span::raw(format!("{:>3} ", state.aggregate.pending)),
        Span::styled("EXPIRED ", Style::default().fg(Color::LightYellow)),
        Span::raw(format!("{:>3} ", state.aggregate.expired)),
        Span::styled("DEAD ", Style::default().fg(Color::Red)),
        Span::raw(format!("{:>3}", state.aggregate.dead)),
    ]);
    let line2 = Line::from(vec![
        Span::styled("MINTS ", Style::default().fg(Color::Cyan)),
        Span::raw(format!(
            "{:>10} ",
            crate::api::types::format_rpow(state.aggregate.total_mints)
        )),
        Span::styled("BALANCE ", Style::default().fg(Color::Cyan)),
        Span::raw(format!(
            "{:>10} ",
            crate::api::types::format_rpow(state.aggregate.total_balance)
        )),
        Span::styled("RATE ", Style::default().fg(Color::Magenta)),
        Span::raw(format!("{:.1} mints/min", state.mints_per_minute())),
    ]);

    let para = Paragraph::new(vec![line1, line2]).block(
        Block::default()
            .title(title)
            .title_style(Style::default().add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan)),
    );
    f.render_widget(para, area);
}

fn draw_table(f: &mut Frame, area: ratatui::layout::Rect, state: &UiState) {
    let header = Row::new(vec![
        Cell::from("EMAIL").bold(),
        Cell::from("STATUS").bold(),
        Cell::from("BAL").bold(),
        Cell::from("MINTED").bold(),
        Cell::from("LAST MINT").bold(),
        Cell::from("ERR").bold(),
    ])
    .style(Style::default().bg(Color::DarkGray));

    let mut rows: Vec<&AccountRow> = state.accounts.values().collect();
    rows.sort_by(|a, b| {
        b.minted_total
            .cmp(&a.minted_total)
            .then(a.email.cmp(&b.email))
    });
    let body: Vec<Row> = rows
        .iter()
        .take((area.height as usize).saturating_sub(2))
        .map(|r| {
            let status_cell = status_cell(&r.status);
            let last_mint = match r.last_mint_at {
                Some(t) => format_relative(Utc::now() - t),
                None => "-".to_string(),
            };
            let err_disp = match &r.last_error {
                Some(e) => trim(e, 18),
                None => "-".to_string(),
            };
            Row::new(vec![
                Cell::from(trim(&r.email, 32)),
                status_cell,
                Cell::from(format!("{:>10}", crate::api::types::format_rpow(r.balance))),
                Cell::from(format!("{:>10}", crate::api::types::format_rpow(r.minted_total))),
                Cell::from(format!("{:>9}", last_mint)),
                Cell::from(err_disp).style(Style::default().fg(Color::Red)),
            ])
        })
        .collect();

    let widths = [
        Constraint::Min(20),
        Constraint::Length(8),
        Constraint::Length(11),
        Constraint::Length(11),
        Constraint::Length(11),
        Constraint::Min(10),
    ];

    let table = Table::new(body, widths).header(header).block(
        Block::default()
            .title(format!(" Accounts ({}) ", rows.len()))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Blue)),
    );
    f.render_widget(table, area);
}

fn draw_log(f: &mut Frame, area: ratatui::layout::Rect, state: &UiState) {
    let max = (area.height as usize).saturating_sub(2).max(1);
    let lines: Vec<Line> = state
        .log_lines
        .iter()
        .rev()
        .take(max)
        .rev()
        .map(|(t, lvl, msg)| {
            let color = match lvl {
                LogLevel::Info => Color::Gray,
                LogLevel::Warn => Color::Yellow,
                LogLevel::Error => Color::Red,
            };
            let prefix = format!("{} ", t.format("%H:%M:%S"));
            Line::from(vec![
                Span::styled(prefix, Style::default().fg(Color::DarkGray)),
                Span::styled(msg.clone(), Style::default().fg(color)),
            ])
        })
        .collect();
    let para = Paragraph::new(lines).block(
        Block::default()
            .title(" Log ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray)),
    );
    f.render_widget(para, area);
}

fn draw_hint(f: &mut Frame, area: ratatui::layout::Rect) {
    let hint = Paragraph::new(Line::from(vec![
        Span::styled(" [q] quit ", Style::default().fg(Color::DarkGray)),
        Span::raw("\u{00a0}\u{00a0}"),
        Span::styled(
            " sort: minted desc ",
            Style::default().fg(Color::DarkGray),
        ),
    ]));
    f.render_widget(hint, area);
}

fn status_cell(status: &AccountStatus) -> Cell<'static> {
    let (label, color) = match status {
        AccountStatus::Active => ("ACTIVE", Color::Green),
        AccountStatus::Pending => ("PENDING", Color::Yellow),
        AccountStatus::Expired => ("EXPIRED", Color::LightYellow),
        AccountStatus::Banned => ("BANNED", Color::Red),
        AccountStatus::Dead => ("DEAD", Color::Red),
    };
    Cell::from(label).style(Style::default().fg(color).add_modifier(Modifier::BOLD))
}

fn trim(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('\u{2026}');
        out
    }
}

fn format_relative(d: chrono::Duration) -> String {
    let secs = d.num_seconds().max(0);
    if secs < 60 {
        format!("{}s ago", secs)
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86400)
    }
}

fn format_duration_compact(d: chrono::Duration) -> String {
    let secs = d.num_seconds().max(0);
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{:02}h{:02}m", h, m)
    } else if m > 0 {
        format!("{:02}m{:02}s", m, s)
    } else {
        format!("{:02}s", s)
    }
}

/// Allow [`StateStore`] snapshots to seed the dashboard at boot
/// (so existing accounts show up before any events arrive).
pub async fn seed_from_state(state: &StateStore, bus: &DashBus) {
    let snap = state.snapshot().await;
    for r in snap.accounts {
        bus.send(DashEvent::AccountStateChanged {
            email: r.email,
            status: r.status,
            balance: r.balance,
            minted_total: r.minted_total,
            last_error: r.last_error,
            timestamp: Utc::now(),
        });
    }
}
