//! Local offline speech-to-text for the personal edition.
//!
//! The browser cannot run a reliable speech recognizer inside Electron (the
//! Web Speech API depends on an online Google service), so the client records
//! audio locally and sends it here. This module decodes the audio to a temp
//! WAV, calls a local Whisper transcriber (faster-whisper via a small Python
//! helper), and returns the transcript. No network / API key is required at
//! runtime — the model is cached locally after first use.
//!
//! Config lives in `<OCTOP_HOME>/voice.json`:
//!   {"python": "", "script": "", "model": "base", "language": "zh"}
//! Empty `python`/`script` means auto-detect.

use crate::personal::personal_root;
use base64::Engine as _;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

static VOICE_LOCK: Mutex<()> = Mutex::new(());

const MAX_AUDIO_BYTES: usize = 12 * 1024 * 1024; // 12 MiB decoded WAV
const DEFAULT_MODEL: &str = "base";
const DEFAULT_LANGUAGE: &str = "zh";

#[derive(Debug, Clone)]
pub struct VoiceError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}
impl VoiceError {
    fn new(code: &'static str, status: u16, msg: impl Into<String>) -> Self {
        Self { code, status, message: msg.into() }
    }
}
pub type VoiceResult<T> = Result<T, VoiceError>;

fn file() -> PathBuf { personal_root().join("voice.json") }

fn load_config() -> Value {
    fs::read_to_string(file())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}))
}

/// Save voice settings (python path, script path, model, language).
pub fn save_config(body: &Value) -> VoiceResult<Value> {
    let _g = VOICE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut cfg = load_config();
    for key in ["python", "script", "model", "language"] {
        if let Some(v) = body.get(key) {
            let s = v.as_str().unwrap_or("").trim();
            cfg[key] = json!(s);
        }
    }
    let path = file();
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).map_err(|e| VoiceError::new("VOICE_IO", 500, e.to_string()))?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&cfg).unwrap_or_default())
        .map_err(|e| VoiceError::new("VOICE_IO", 500, e.to_string()))?;
    fs::rename(&tmp, &path).map_err(|e| VoiceError::new("VOICE_IO", 500, e.to_string()))?;
    Ok(json!({"ok": true, "config": public_config(&cfg)}))
}

/// Config without absolute secrets; only paths/model are shown to the client.
fn public_config(cfg: &Value) -> Value {
    let model = str_at(cfg, "model");
    let language = str_at(cfg, "language");
    json!({
        "python": str_at(cfg, "python"),
        "script": str_at(cfg, "script"),
        "model": if model.is_empty() { DEFAULT_MODEL.to_string() } else { model },
        "language": if language.is_empty() { DEFAULT_LANGUAGE.to_string() } else { language },
    })
}

fn str_at(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

/// Status of the local transcriber: whether python + script + dependency are
/// ready. Used by the UI to show setup guidance when the voice plugin is on.
pub fn status() -> Value {
    let cfg = load_config();
    let python = resolve_python(&cfg);
    let script = resolve_script(&cfg);
    let mut checks = json!({
        "python": python.as_deref().unwrap_or(""),
        "script": script.as_deref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
        "python_found": python.is_some(),
        "script_found": script.as_ref().map(|p| p.is_file()).unwrap_or(false),
    });
    let ready = python.is_some()
        && script.as_ref().map(|p| p.is_file()).unwrap_or(false)
        && dependency_ready(python.as_deref(), script.as_deref());
    checks["dependency_ready"] = json!(dependency_ready(python.as_deref(), script.as_deref()));
    checks["ready"] = json!(ready);
    checks["config"] = public_config(&cfg);
    checks
}

/// Probe faster-whisper availability by importing it in the resolved python.
fn dependency_ready(python: Option<&str>, script: Option<&Path>) -> bool {
    let (Some(py), Some(_script)) = (python, script) else { return false };
    Command::new(py)
        .args(["-c", "import faster_whisper"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Whether a configured python file name is on the safe allowlist (M8).
fn python_name_allowed(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    matches!(l.as_str(), "python" | "python3" | "python.exe" | "pythonw.exe")
        || l.starts_with("python3.")
}

/// A configured python path is only accepted when its file name is a known
/// python executable and, when absolute, the file actually exists. Anything
/// else (e.g. /bin/sh or C:\Windows\System32\cmd.exe) is rejected so the
/// transcribe command can never launch an arbitrary program.
fn python_config_allowed(configured: &str) -> bool {
    if configured.is_empty() {
        return false;
    }
    let path = Path::new(configured);
    let name_ok = path
        .file_name()
        .map(|n| python_name_allowed(&n.to_string_lossy()))
        .unwrap_or(false);
    name_ok && (!path.is_absolute() || path.is_file())
}

fn resolve_python(cfg: &Value) -> Option<String> {
    let configured = str_at(cfg, "python");
    let candidates: Vec<String> = if python_config_allowed(&configured) {
        vec![configured]
    } else {
        // Rejected or unset configuration falls back to plain PATH discovery.
        vec!["python".into(), "python3".into()]
    };
    for c in candidates {
        if Command::new(&c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
            return Some(c);
        }
    }
    None
}

fn resolve_script(cfg: &Value) -> Option<PathBuf> {
    let configured = str_at(cfg, "script");
    if !configured.is_empty() {
        let p = PathBuf::from(&configured);
        return if p.is_file() { Some(p) } else { None };
    }
    // Default locations. The packaged layout is <client>/resources/bin/octop-api.exe
    // with the helper at <client>/resources/voice/transcribe.py, i.e. one level
    // up from the executable directory. Also try the current dir and OCTOP_HOME.
    let mut candidates: Vec<PathBuf> = vec![
        personal_root().join("resources/voice/transcribe.py"),
        PathBuf::from("resources/voice/transcribe.py"),
        PathBuf::from("voice/transcribe.py"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            candidates.push(bin_dir.join("../voice/transcribe.py"));
            candidates.push(bin_dir.join("voice/transcribe.py"));
            candidates.push(bin_dir.join("../../resources/voice/transcribe.py"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Decode a base64 audio payload. Accepts raw base64 or a data URL.
fn decode_audio(encoded: &str) -> VoiceResult<Vec<u8>> {
    let raw = encoded.trim();
    if raw.is_empty() { return Err(VoiceError::new("VOICE_EMPTY", 400, "音频数据为空")); }
    let payload = if let Some(idx) = raw.find(",;base64,") {
        &raw[idx + ",;base64,".len()..]
    } else if let Some(idx) = raw.find(";base64,") {
        &raw[idx + ";base64,".len()..]
    } else {
        raw
    };
    use base64::engine::general_purpose::STANDARD;
    let bytes = STANDARD.decode(payload.as_bytes())
        .map_err(|e| VoiceError::new("VOICE_FORMAT", 400, format!("音频解码失败：{e}")))?;
    if bytes.is_empty() { return Err(VoiceError::new("VOICE_EMPTY", 400, "音频数据为空")); }
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err(VoiceError::new("VOICE_TOO_LARGE", 413, "音频过大，请缩短录音时间"));
    }
    // WAV magic check; the client always sends 16 kHz PCM16 WAV.
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(VoiceError::new("VOICE_FORMAT", 400, "音频格式不正确，需要 WAV"));
    }
    Ok(bytes)
}

/// Transcribe a base64 WAV recording using the local Whisper helper.
pub fn transcribe(encoded: &str) -> VoiceResult<Value> {
    let _g = VOICE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let cfg = load_config();
    let python = resolve_python(&cfg).ok_or_else(|| VoiceError::new(
        "VOICE_NOT_INSTALLED", 503,
        "未找到 Python。请在「插件 → 语音输入 → 设置」中填写 Python 路径。"))?;
    let script = resolve_script(&cfg).ok_or_else(|| VoiceError::new(
        "VOICE_NOT_INSTALLED", 503,
        "未找到转写脚本 transcribe.py。请检查客户端资源目录或手动指定脚本路径。"))?;
    if !dependency_ready(Some(&python), Some(script.as_path())) {
        return Err(VoiceError::new(
            "VOICE_NOT_INSTALLED", 503,
            "缺少本地转写依赖 faster-whisper。请运行：python -m pip install faster-whisper -i https://pypi.tuna.tsinghua.edu.cn/simple",
        ));
    }
    let bytes = decode_audio(encoded)?;
    let model = { let m = str_at(&cfg, "model"); if m.is_empty() { DEFAULT_MODEL.to_string() } else { m } };
    let language = { let l = str_at(&cfg, "language"); if l.is_empty() { DEFAULT_LANGUAGE.to_string() } else { l } };

    let tmp_dir = std::env::temp_dir().join(format!("octop-voice-{}-{}", std::process::id(), now_ms()));
    let result = (|| -> VoiceResult<String> {
        fs::create_dir_all(&tmp_dir).map_err(|e| VoiceError::new("VOICE_IO", 500, e.to_string()))?;
        let wav = tmp_dir.join("audio.wav");
        fs::write(&wav, &bytes).map_err(|e| VoiceError::new("VOICE_IO", 500, e.to_string()))?;
        let output = Command::new(&python)
            .arg(&script)
            .arg(&wav)
            .arg(&model)
            .arg(&language)
            .output()
            .map_err(|e| VoiceError::new("VOICE_FAILED", 500, format!("启动转写失败：{e}")))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let code = if err.contains("FASTER_WHISPER_MISSING") { "VOICE_NOT_INSTALLED" } else { "VOICE_FAILED" };
            return Err(VoiceError::new(code, 500, if err.is_empty() { "转写失败".into() } else { err }));
        }
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if text.is_empty() {
            return Err(VoiceError::new("VOICE_NO_SPEECH", 422, "没有识别到语音，请靠近麦克风再试"));
        }
        Ok(text)
    })();
    let _ = fs::remove_dir_all(&tmp_dir);
    let text = result?;
    Ok(json!({"ok": true, "text": text, "model": model, "language": language}))
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_audio_accepts_raw_and_data_url_and_rejects_bad() {
        let wav = b"RIFF____WAVEfmt data";
        let raw = base64::engine::general_purpose::STANDARD.encode(wav);
        assert_eq!(decode_audio(&raw).unwrap().len(), wav.len());
        let url = format!("data:audio/wav;base64,{raw}");
        assert_eq!(decode_audio(&url).unwrap().len(), wav.len());
        assert_eq!(decode_audio("").unwrap_err().code, "VOICE_EMPTY");
        let not_wav = base64::engine::general_purpose::STANDARD.encode(b"hello world");
        assert_eq!(decode_audio(&not_wav).unwrap_err().code, "VOICE_FORMAT");
    }

    #[test]
    fn public_config_uses_defaults() {
        let c = public_config(&json!({}));
        assert_eq!(c["model"], DEFAULT_MODEL);
        assert_eq!(c["language"], DEFAULT_LANGUAGE);
        assert_eq!(c["python"], "");
    }

    #[test]
    fn python_config_allows_only_known_python_names() {
        for ok in ["python", "python3", "python3.11", "python.exe", "PYTHON.EXE", "pythonw.exe"] {
            assert!(python_config_allowed(ok), "should allow {ok}");
        }
        for bad in ["/bin/sh", "C:\\Windows\\System32\\cmd.exe", "cmd.exe", "bash"] {
            assert!(!python_config_allowed(bad), "should reject {bad}");
        }
        // An absolute path must point at an existing file.
        let missing = std::env::temp_dir().join("octop-no-such-dir/python");
        assert!(!python_config_allowed(missing.to_string_lossy().as_ref()));
    }

    #[test]
    fn resolve_python_never_returns_a_malicious_program() {
        for bad in ["/bin/sh", "C:\\Windows\\System32\\cmd.exe"] {
            let cfg = json!({"python": bad});
            let resolved = resolve_python(&cfg);
            assert!(resolved.as_deref() != Some(bad), "accepted {bad} as python");
        }
    }
}
