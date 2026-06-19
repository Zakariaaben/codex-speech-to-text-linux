use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use clap::{Parser, Subcommand};
use dialoguer::{theme::ColorfulTheme, Select};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

const DEFAULT_CONFIG_NAME: &str = "codex-speech-to-text";
const SOCKET_NAME: &str = "codex-stt.sock";
const TEMP_AUDIO_FILE: &str = "codex-stt-recording.webm";
const HISTORY_FILE: &str = "history.json";
const MAX_HISTORY_ENTRIES: usize = 100;

/// Codex auth.json format (from ~/.codex/auth.json)
#[derive(Debug, Clone, Deserialize)]
struct CodexAuth {
    tokens: Option<CodexTokens>,
}

#[derive(Debug, Clone, Deserialize)]
struct CodexTokens {
    access_token: Option<String>,
    account_id: Option<String>,
}

#[derive(Parser)]
#[command(name = "codex-speech-to-text")]
#[command(about = "System-wide speech-to-text using the Codex transcription API")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start or toggle recording. If already recording, stop and transcribe.
    Toggle,
    /// Start recording audio
    Start,
    /// Stop recording and transcribe
    Stop,
    /// Run the daemon that handles recording state
    Daemon,
    /// Transcribe an audio file directly
    Transcribe {
        /// Path to audio file
        #[arg(short, long)]
        file: PathBuf,
    },
    /// Show current status
    Status,
    /// Print configuration info and check setup
    Doctor,
    /// Initialize or update configuration
    Init,
    /// Browse and copy from transcription history
    History {
        /// Show last N entries (default: 20)
        #[arg(short, long, default_value = "20")]
        limit: usize,
    },
    /// Clear transcription history
    ClearHistory,
}

/// A single transcription history entry
#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryEntry {
    timestamp: DateTime<Local>,
    transcript: String,
}

/// History storage
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct History {
    entries: Vec<HistoryEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Config {
    /// Bearer token for authentication (from Codex Desktop) - optional if using ~/.codex/auth.json
    #[serde(default)]
    access_token: Option<String>,
    /// Optional ChatGPT account ID
    #[serde(default)]
    account_id: Option<String>,
    /// Output mode: "clipboard", "type", or "both"
    #[serde(default = "default_output_mode")]
    output_mode: String,
    /// Language hint for transcription (e.g., "en", "fr")
    #[serde(default)]
    language: Option<String>,
    /// Audio backend: "auto", "pipewire", "pulseaudio"
    #[serde(default = "default_audio_backend")]
    audio_backend: String,
    /// Cleanup transcript (fix punctuation, etc.)
    #[serde(default = "default_cleanup")]
    cleanup_enabled: bool,
}

/// Runtime config with resolved access token
#[derive(Debug, Clone)]
struct ResolvedConfig {
    access_token: String,
    account_id: Option<String>,
    output_mode: String,
    language: Option<String>,
    audio_backend: String,
    cleanup_enabled: bool,
}

fn default_output_mode() -> String {
    "clipboard".to_string()
}

fn default_audio_backend() -> String {
    "auto".to_string()
}

fn default_cleanup() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum DaemonMessage {
    Start,
    Stop,
    Toggle,
    Status,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DaemonResponse {
    success: bool,
    message: String,
    recording: bool,
    transcript: Option<String>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Toggle => send_daemon_message(DaemonMessage::Toggle),
        Commands::Start => send_daemon_message(DaemonMessage::Start),
        Commands::Stop => send_daemon_message(DaemonMessage::Stop),
        Commands::Status => send_daemon_message(DaemonMessage::Status),
        Commands::Daemon => run_daemon(),
        Commands::Transcribe { file } => transcribe_file(&file),
        Commands::Doctor => doctor(),
        Commands::Init => init_config(),
        Commands::History { limit } => show_history(limit),
        Commands::ClearHistory => clear_history(),
    }
}

fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(DEFAULT_CONFIG_NAME)
}

fn history_path() -> PathBuf {
    data_dir().join(HISTORY_FILE)
}

fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(DEFAULT_CONFIG_NAME)
}

fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

fn codex_auth_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".codex/auth.json")
}

fn socket_path() -> PathBuf {
    dirs::runtime_dir()
        .or_else(|| env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(SOCKET_NAME)
}

fn temp_audio_path() -> PathBuf {
    dirs::runtime_dir()
        .or_else(|| env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(TEMP_AUDIO_FILE)
}

fn load_codex_auth() -> Result<CodexAuth> {
    let path = codex_auth_path();
    let content = fs::read_to_string(&path)
        .with_context(|| format!("Failed to read Codex auth from {}", path.display()))?;
    serde_json::from_str(&content).context("Failed to parse Codex auth.json")
}

fn load_config() -> Result<Config> {
    let path = config_path();
    if !path.exists() {
        // Return default config if no config file exists
        return Ok(Config {
            access_token: None,
            account_id: None,
            output_mode: default_output_mode(),
            language: None,
            audio_backend: default_audio_backend(),
            cleanup_enabled: default_cleanup(),
        });
    }
    let content = fs::read_to_string(&path)
        .with_context(|| format!("Failed to read config from {}", path.display()))?;
    serde_json::from_str(&content).context("Failed to parse config")
}

fn resolve_config() -> Result<ResolvedConfig> {
    let config = load_config()?;
    
    // Try to get access token from config first, then from ~/.codex/auth.json
    let (access_token, account_id) = if let Some(token) = config.access_token.clone() {
        (token, config.account_id.clone())
    } else {
        // Try to load from Codex auth.json
        let codex_auth = load_codex_auth()
            .context("No access_token in config and failed to read ~/.codex/auth.json")?;
        
        let tokens = codex_auth.tokens
            .context("No tokens found in ~/.codex/auth.json")?;
        
        let token = tokens.access_token
            .context("No access_token found in ~/.codex/auth.json")?;
        
        let account_id = config.account_id.or(tokens.account_id);
        (token, account_id)
    };
    
    Ok(ResolvedConfig {
        access_token,
        account_id,
        output_mode: config.output_mode,
        language: config.language,
        audio_backend: config.audio_backend,
        cleanup_enabled: config.cleanup_enabled,
    })
}

fn save_config(config: &Config) -> Result<()> {
    let dir = config_dir();
    fs::create_dir_all(&dir)?;
    let path = config_path();
    let content = serde_json::to_string_pretty(config)?;
    fs::write(&path, content)?;
    // Set restrictive permissions since it contains the token
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn init_config() -> Result<()> {
    let dir = config_dir();
    fs::create_dir_all(&dir)?;

    let path = config_path();
    
    // Check if we can use Codex auth
    let codex_auth_available = load_codex_auth()
        .ok()
        .and_then(|auth| auth.tokens)
        .and_then(|tokens| tokens.access_token)
        .is_some();
    
    if codex_auth_available {
        println!("Found Codex authentication at: {}", codex_auth_path().display());
        println!("Will use access token from ~/.codex/auth.json automatically.\n");
    }
    
    if path.exists() {
        println!("Config already exists at: {}", path.display());
        println!("Edit it manually or delete it to reinitialize.");
        return Ok(());
    }

    let config = Config {
        access_token: None, // Will use ~/.codex/auth.json
        account_id: None,
        output_mode: "clipboard".to_string(),
        language: None,
        audio_backend: "auto".to_string(),
        cleanup_enabled: true,
    };

    save_config(&config)?;
    println!("Configuration saved to: {}", path.display());
    
    if codex_auth_available {
        println!("\nUsing Codex authentication from ~/.codex/auth.json");
    } else {
        println!("\nWARNING: No Codex auth found at ~/.codex/auth.json");
        println!("You can either:");
        println!("  1. Run Codex Desktop to create auth.json");
        println!("  2. Edit {} and add your access_token", path.display());
    }
    
    println!("\nYou can now run:");
    println!("  codex-speech-to-text daemon &   # Start the daemon");
    println!("  codex-speech-to-text toggle     # Start/stop recording");

    Ok(())
}

fn doctor() -> Result<()> {
    println!("=== Codex Speech-to-Text Doctor ===\n");

    // Check Codex auth.json
    print!("Codex auth (~/.codex/auth.json): ");
    let codex_auth = load_codex_auth();
    match &codex_auth {
        Ok(auth) => {
            if let Some(tokens) = &auth.tokens {
                if let Some(token) = &tokens.access_token {
                    println!("OK");
                    println!("  Path: {}", codex_auth_path().display());
                    println!(
                        "  Token: {}...{}",
                        &token[..8.min(token.len())],
                        if token.len() > 16 {
                            &token[token.len() - 4..]
                        } else {
                            ""
                        }
                    );
                    if let Some(account_id) = &tokens.account_id {
                        println!("  Account ID: {}", account_id);
                    }
                } else {
                    println!("MISSING TOKEN");
                }
            } else {
                println!("NO TOKENS");
            }
        }
        Err(_) => {
            println!("NOT FOUND");
            println!("  Run Codex Desktop to create auth.json");
        }
    }

    // Check config
    print!("\nConfiguration: ");
    match load_config() {
        Ok(config) => {
            println!("OK");
            println!("  Path: {}", config_path().display());
            println!("  Output mode: {}", config.output_mode);
            println!("  Audio backend: {}", config.audio_backend);
            println!(
                "  Language: {}",
                config.language.as_deref().unwrap_or("auto")
            );
            if let Some(token) = &config.access_token {
                println!(
                    "  Token (override): {}...{}",
                    &token[..8.min(token.len())],
                    if token.len() > 16 {
                        &token[token.len() - 4..]
                    } else {
                        ""
                    }
                );
            } else {
                println!("  Token: using ~/.codex/auth.json");
            }
        }
        Err(_) => {
            println!("NOT FOUND (using defaults)");
            println!("  Run: codex-speech-to-text init");
        }
    }
    
    // Check resolved config
    print!("\nResolved auth: ");
    match resolve_config() {
        Ok(_) => println!("OK"),
        Err(e) => {
            println!("FAILED");
            println!("  Error: {}", e);
        }
    }

    // Check audio backends
    println!("\nAudio backends:");
    let pw_record = command_exists("pw-record");
    let parec = command_exists("parec");
    let ffmpeg = command_exists("ffmpeg");

    println!(
        "  pw-record (PipeWire): {}",
        if pw_record { "available" } else { "not found" }
    );
    println!(
        "  parec (PulseAudio): {}",
        if parec { "available" } else { "not found" }
    );
    println!(
        "  ffmpeg (encoding): {}",
        if ffmpeg { "available" } else { "not found" }
    );

    if !pw_record && !parec {
        println!("\n  WARNING: No audio recording backend found!");
        println!("  Install pipewire or pulseaudio-utils");
    }
    if !ffmpeg {
        println!("\n  WARNING: ffmpeg not found!");
        println!("  Install ffmpeg for audio encoding");
    }

    // Check clipboard tools
    println!("\nClipboard tools:");
    let wl_copy = command_exists("wl-copy");
    let xclip = command_exists("xclip");
    let xsel = command_exists("xsel");

    println!(
        "  wl-copy (Wayland): {}",
        if wl_copy { "available" } else { "not found" }
    );
    println!(
        "  xclip (X11): {}",
        if xclip { "available" } else { "not found" }
    );
    println!(
        "  xsel (X11): {}",
        if xsel { "available" } else { "not found" }
    );

    // Check typing tools
    println!("\nTyping tools:");
    let ydotool = command_exists("ydotool");
    let xdotool = command_exists("xdotool");
    let wtype = command_exists("wtype");

    println!(
        "  ydotool: {}",
        if ydotool { "available" } else { "not found" }
    );
    println!(
        "  wtype (Wayland): {}",
        if wtype { "available" } else { "not found" }
    );
    println!(
        "  xdotool (X11): {}",
        if xdotool { "available" } else { "not found" }
    );

    // Check daemon
    println!("\nDaemon:");
    let socket = socket_path();
    if socket.exists() {
        match send_daemon_message_inner(DaemonMessage::Status) {
            Ok(response) => {
                println!("  Status: running");
                println!(
                    "  Recording: {}",
                    if response.recording { "yes" } else { "no" }
                );
            }
            Err(_) => {
                println!("  Status: socket exists but daemon not responding");
                println!("  Try: rm {} && codex-speech-to-text daemon", socket.display());
            }
        }
    } else {
        println!("  Status: not running");
        println!("  Start with: codex-speech-to-text daemon &");
    }

    Ok(())
}

fn command_exists(cmd: &str) -> bool {
    Command::new("which")
        .arg(cmd)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn send_daemon_message(msg: DaemonMessage) -> Result<()> {
    match send_daemon_message_inner(msg) {
        Ok(response) => {
            if let Some(transcript) = &response.transcript {
                println!("{}", transcript);
            } else {
                println!("{}", response.message);
            }
            if !response.success {
                std::process::exit(1);
            }
            Ok(())
        }
        Err(e) => {
            eprintln!("Failed to connect to daemon: {}", e);
            eprintln!("Start the daemon with: codex-speech-to-text daemon &");
            std::process::exit(1);
        }
    }
}

fn send_daemon_message_inner(msg: DaemonMessage) -> Result<DaemonResponse> {
    let socket = socket_path();
    let mut stream = UnixStream::connect(&socket).context("Failed to connect to daemon socket")?;

    let msg_bytes = serde_json::to_vec(&msg)?;
    stream.write_all(&msg_bytes)?;
    stream.shutdown(std::net::Shutdown::Write)?;

    let mut response_bytes = Vec::new();
    stream.read_to_end(&mut response_bytes)?;

    serde_json::from_slice(&response_bytes).context("Failed to parse daemon response")
}

fn run_daemon() -> Result<()> {
    let config = resolve_config().context(
        "Failed to resolve config. Run 'codex-speech-to-text init' or ensure ~/.codex/auth.json exists.",
    )?;

    let socket = socket_path();

    // Remove stale socket
    if socket.exists() {
        fs::remove_file(&socket)?;
    }

    let listener = UnixListener::bind(&socket).context("Failed to bind daemon socket")?;

    // Set socket permissions
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    }

    println!("Daemon listening on: {}", socket.display());

    let recording = Arc::new(AtomicBool::new(false));
    let recorder: Arc<std::sync::Mutex<Option<Child>>> = Arc::new(std::sync::Mutex::new(None));

    // Handle SIGTERM/SIGINT for cleanup
    let socket_cleanup = socket.clone();
    ctrlc_handler(move || {
        let _ = fs::remove_file(&socket_cleanup);
        std::process::exit(0);
    });

    for stream in listener.incoming() {
        match stream {
            Ok(mut stream) => {
                let mut buf = Vec::new();
                if stream.read_to_end(&mut buf).is_err() {
                    continue;
                }

                let msg: DaemonMessage = match serde_json::from_slice(&buf) {
                    Ok(m) => m,
                    Err(_) => continue,
                };

                let response =
                    handle_daemon_message(&config, msg, &recording, &recorder);

                let _ = stream.write_all(&serde_json::to_vec(&response).unwrap_or_default());
            }
            Err(e) => {
                eprintln!("Connection error: {}", e);
            }
        }
    }

    Ok(())
}

fn ctrlc_handler<F: Fn() + Send + 'static>(handler: F) {
    // Simple signal handling - just spawn a thread that waits for signals
    std::thread::spawn(move || {
        let mut signals = Vec::new();
        for sig in [libc::SIGTERM, libc::SIGINT] {
            signals.push(sig);
        }

        unsafe {
            let mut mask: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut mask);
            for sig in &signals {
                libc::sigaddset(&mut mask, *sig);
            }
            libc::sigprocmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut());

            let mut sig: i32 = 0;
            libc::sigwait(&mask, &mut sig);
        }

        handler();
    });
}

fn handle_daemon_message(
    config: &ResolvedConfig,
    msg: DaemonMessage,
    recording: &Arc<AtomicBool>,
    recorder: &Arc<std::sync::Mutex<Option<Child>>>,
) -> DaemonResponse {
    match msg {
        DaemonMessage::Status => DaemonResponse {
            success: true,
            message: if recording.load(Ordering::SeqCst) {
                "Recording in progress".to_string()
            } else {
                "Idle".to_string()
            },
            recording: recording.load(Ordering::SeqCst),
            transcript: None,
        },
        DaemonMessage::Start => {
            if recording.load(Ordering::SeqCst) {
                return DaemonResponse {
                    success: false,
                    message: "Already recording".to_string(),
                    recording: true,
                    transcript: None,
                };
            }

            match start_recording(config, recorder) {
                Ok(()) => {
                    recording.store(true, Ordering::SeqCst);
                    // Start visual indicator
                    start_recording_indicator();
                    DaemonResponse {
                        success: true,
                        message: "Recording started".to_string(),
                        recording: true,
                        transcript: None,
                    }
                }
                Err(e) => DaemonResponse {
                    success: false,
                    message: format!("Failed to start recording: {}", e),
                    recording: false,
                    transcript: None,
                },
            }
        }
        DaemonMessage::Stop => {
            if !recording.load(Ordering::SeqCst) {
                return DaemonResponse {
                    success: false,
                    message: "Not recording".to_string(),
                    recording: false,
                    transcript: None,
                };
            }

            recording.store(false, Ordering::SeqCst);

            // Switch indicator to transcribing state
            switch_indicator_to_transcribing();

            // Stop the recorder - send SIGINT to let ffmpeg finalize the file properly
            if let Ok(mut guard) = recorder.lock() {
                if let Some(mut child) = guard.take() {
                    // Send SIGINT instead of SIGKILL to allow ffmpeg to finalize
                    unsafe {
                        libc::kill(child.id() as i32, libc::SIGINT);
                    }
                    let _ = child.wait();
                }
            }

            // Small delay to ensure file is written
            std::thread::sleep(Duration::from_millis(300));

            // Transcribe
            let audio_path = temp_audio_path();
            match transcribe_and_output(config, &audio_path) {
                Ok(transcript) => {
                    // Stop indicator
                    stop_recording_indicator();
                    // Save to history
                    let _ = add_to_history(&transcript);
                    // Clean up audio file
                    let _ = fs::remove_file(&audio_path);
                    DaemonResponse {
                        success: true,
                        message: "Transcription complete".to_string(),
                        recording: false,
                        transcript: Some(transcript),
                    }
                }
                Err(e) => {
                    // Stop indicator
                    stop_recording_indicator();
                    let _ = notify("Transcription failed", &e.to_string());
                    DaemonResponse {
                        success: false,
                        message: format!("Transcription failed: {}", e),
                        recording: false,
                        transcript: None,
                    }
                }
            }
        }
        DaemonMessage::Toggle => {
            if recording.load(Ordering::SeqCst) {
                handle_daemon_message(config, DaemonMessage::Stop, recording, recorder)
            } else {
                handle_daemon_message(config, DaemonMessage::Start, recording, recorder)
            }
        }
    }
}

fn start_recording(
    _config: &ResolvedConfig,
    recorder: &Arc<std::sync::Mutex<Option<Child>>>,
) -> Result<()> {
    let audio_path = temp_audio_path();

    // ffmpeg is required - matching codex-dictate.mjs exactly
    if !command_exists("ffmpeg") {
        anyhow::bail!("ffmpeg is required for audio recording. Install ffmpeg.");
    }

    // Record directly to webm using ffmpeg with PulseAudio input
    // This matches codex-dictate.mjs: ffmpegArgs.push("-ac", "1", "-ar", "16000", "-c:a", "libopus", path);
    let child = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel", "error",
            "-y",
            "-f", "pulse",
            "-i", "default",
            "-ac", "1",
            "-ar", "16000",
            "-c:a", "libopus",
            audio_path.to_str().unwrap(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Failed to start ffmpeg recording")?;

    if let Ok(mut guard) = recorder.lock() {
        *guard = Some(child);
    }

    Ok(())
}

fn transcribe_file(path: &PathBuf) -> Result<()> {
    let config = resolve_config()?;

    let transcript = transcribe_audio(&config, path)?;
    println!("{}", transcript);

    Ok(())
}

fn transcribe_and_output(config: &ResolvedConfig, audio_path: &PathBuf) -> Result<String> {
    let transcript = transcribe_audio(config, audio_path)?;

    // Output based on mode
    match config.output_mode.as_str() {
        "clipboard" => {
            copy_to_clipboard(&transcript)?;
        }
        "type" => {
            type_text(&transcript)?;
        }
        "both" => {
            copy_to_clipboard(&transcript)?;
            type_text(&transcript)?;
        }
        _ => {
            copy_to_clipboard(&transcript)?;
        }
    }

    Ok(transcript)
}

fn transcribe_audio(config: &ResolvedConfig, audio_path: &PathBuf) -> Result<String> {
    // Read audio file
    let audio_data = fs::read(audio_path).context("Failed to read audio file")?;

    // Determine content type based on extension
    let content_type = match audio_path.extension().and_then(|e| e.to_str()) {
        Some("webm") => "audio/webm",
        Some("ogg") => "audio/ogg",
        Some("mp3") => "audio/mp3",
        Some("wav") => "audio/wav",
        Some("m4a") => "audio/m4a",
        _ => "audio/ogg",
    };

    // Build multipart form using reqwest's multipart support (like codex-dictate.mjs)
    let file_part = reqwest::blocking::multipart::Part::bytes(audio_data)
        .file_name("codex-dictate.webm")
        .mime_str(content_type)?;

    let mut form = reqwest::blocking::multipart::Form::new()
        .part("file", file_part);

    // Add language if specified
    if let Some(lang) = &config.language {
        form = form.text("language", lang.clone());
    }

    // Build request with headers matching codex-dictate.mjs
    let client = reqwest::blocking::Client::new();
    let mut request = client
        .post("https://chatgpt.com/backend-api/transcribe")
        .header("Authorization", format!("Bearer {}", config.access_token))
        .header("Accept", "application/json")
        .header("originator", "Codex Desktop")
        .header("User-Agent", format!("Codex Desktop/0.1.0 (X11; Linux; {})", std::env::consts::ARCH));

    if let Some(account_id) = &config.account_id {
        // Note: lowercase 'd' in 'Id' to match codex-dictate.mjs
        request = request.header("ChatGPT-Account-Id", account_id);
    }

    let response = request
        .multipart(form)
        .send()
        .context("Failed to send transcription request")?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().unwrap_or_default();
        anyhow::bail!("Transcription API error: {} - {}", status, body);
    }

    let response_json: serde_json::Value =
        response.json().context("Failed to parse transcription response")?;

    // Handle both {text: "..."} and {body: {text: "..."}} response formats
    let transcript = response_json["text"]
        .as_str()
        .or_else(|| response_json["body"]["text"].as_str())
        .unwrap_or("")
        .to_string();

    Ok(transcript)
}

fn copy_to_clipboard(text: &str) -> Result<()> {
    // Try Wayland first (wl-copy), then X11 (xclip, xsel)
    let clipboard_cmds = [
        ("wl-copy", vec![]),
        ("xclip", vec!["-selection", "clipboard"]),
        ("xsel", vec!["--clipboard", "--input"]),
    ];

    for (cmd, args) in clipboard_cmds {
        if command_exists(cmd) {
            let mut child = Command::new(cmd)
                .args(&args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;

            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(text.as_bytes())?;
            }

            let status = child.wait()?;
            if status.success() {
                return Ok(());
            }
        }
    }

    anyhow::bail!("No clipboard tool found. Install wl-copy, xclip, or xsel.")
}

fn type_text(text: &str) -> Result<()> {
    // Try various typing tools
    // ydotool works on both Wayland and X11 but needs ydotoold running
    // wtype is Wayland-only
    // xdotool is X11-only

    let type_cmds = [
        ("ydotool", vec!["type", "--"]),
        ("wtype", vec![]),
        ("xdotool", vec!["type", "--"]),
    ];

    for (cmd, args) in type_cmds {
        if command_exists(cmd) {
            let mut full_args = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            full_args.push(text.to_string());

            let status = Command::new(cmd)
                .args(&full_args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?;

            if status.success() {
                return Ok(());
            }
        }
    }

    anyhow::bail!("No typing tool found. Install ydotool, wtype, or xdotool.")
}

fn notify(summary: &str, body: &str) -> Result<()> {
    if command_exists("notify-send") {
        let _ = Command::new("notify-send")
            .args(["--app-name=Codex STT", summary, body])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    Ok(())
}

// Global indicator process ID
static INDICATOR_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn indicator_script_path() -> PathBuf {
    // Look for the script in several locations
    let locations = [
        // Next to the binary
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.join("recording-indicator.py"))),
        // In ~/.local/share/codex-speech-to-text/
        dirs::data_dir().map(|p| p.join("codex-speech-to-text/recording-indicator.py")),
        // In /usr/share/codex-speech-to-text/
        Some(PathBuf::from("/usr/share/codex-speech-to-text/recording-indicator.py")),
    ];

    for loc in locations.into_iter().flatten() {
        if loc.exists() {
            return loc;
        }
    }

    // Fallback: next to binary (might not exist yet)
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("recording-indicator.py")))
        .unwrap_or_else(|| PathBuf::from("recording-indicator.py"))
}

fn start_recording_indicator() {
    let script_path = indicator_script_path();
    
    if !script_path.exists() {
        // Script not found, skip indicator
        return;
    }

    if let Ok(child) = Command::new("python3")
        .arg(&script_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        INDICATOR_PID.store(child.id(), std::sync::atomic::Ordering::SeqCst);
    }
}

fn stop_recording_indicator() {
    let pid = INDICATOR_PID.swap(0, std::sync::atomic::Ordering::SeqCst);
    if pid != 0 {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
    }
}

fn switch_indicator_to_transcribing() {
    let pid = INDICATOR_PID.load(std::sync::atomic::Ordering::SeqCst);
    if pid != 0 {
        unsafe {
            // Send SIGUSR1 to switch to transcribing state
            libc::kill(pid as i32, libc::SIGUSR1);
        }
    }
}

// ============ History Functions ============

fn load_history() -> History {
    let path = history_path();
    if !path.exists() {
        return History::default();
    }
    
    fs::read_to_string(&path)
        .ok()
        .and_then(|content| serde_json::from_str(&content).ok())
        .unwrap_or_default()
}

fn save_history(history: &History) -> Result<()> {
    let dir = data_dir();
    fs::create_dir_all(&dir)?;
    
    let path = history_path();
    let content = serde_json::to_string_pretty(history)?;
    fs::write(&path, content)?;
    
    Ok(())
}

fn add_to_history(transcript: &str) -> Result<()> {
    let mut history = load_history();
    
    // Add new entry at the beginning
    history.entries.insert(0, HistoryEntry {
        timestamp: Local::now(),
        transcript: transcript.to_string(),
    });
    
    // Limit history size
    if history.entries.len() > MAX_HISTORY_ENTRIES {
        history.entries.truncate(MAX_HISTORY_ENTRIES);
    }
    
    save_history(&history)
}

fn show_history(limit: usize) -> Result<()> {
    let history = load_history();
    
    if history.entries.is_empty() {
        println!("No transcription history yet.");
        return Ok(());
    }
    
    // Take up to `limit` entries
    let entries: Vec<_> = history.entries.iter().take(limit).collect();
    
    // Build display items (truncated)
    let items: Vec<String> = entries
        .iter()
        .map(|entry| {
            let time = entry.timestamp.format("%Y-%m-%d %H:%M");
            let text = entry.transcript.replace('\n', " ");
            let truncated = if text.len() > 60 {
                format!("{}...", &text[..57])
            } else {
                text
            };
            format!("[{}] {}", time, truncated)
        })
        .collect();
    
    // Show interactive selection
    let selection = Select::with_theme(&ColorfulTheme::default())
        .with_prompt("Select a transcription to copy to clipboard (Esc to cancel)")
        .items(&items)
        .default(0)
        .interact_opt()?;
    
    if let Some(index) = selection {
        let transcript = &entries[index].transcript;
        copy_to_clipboard(transcript)?;
        println!("Copied to clipboard: {}", if transcript.len() > 80 {
            format!("{}...", &transcript[..77])
        } else {
            transcript.clone()
        });
    } else {
        println!("Cancelled.");
    }
    
    Ok(())
}

fn clear_history() -> Result<()> {
    let path = history_path();
    if path.exists() {
        fs::remove_file(&path)?;
        println!("History cleared.");
    } else {
        println!("No history to clear.");
    }
    Ok(())
}
