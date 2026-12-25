use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const TOKEN_PREFIX: &str = "uhid_";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_port")]
    pub port: String,
    #[serde(default = "default_baud")]
    pub baud: u32,
    #[serde(default)]
    pub addr: u8,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_key_hold_ms")]
    pub key_hold_ms: u64,
    #[serde(default = "default_key_gap_ms")]
    pub key_gap_ms: u64,
    #[serde(default)]
    pub tokens: Vec<TokenEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TokenEntry {
    pub name: String,
    pub sha256: String,
}

fn default_port() -> String {
    "/dev/ttyACM0".to_string()
}

fn default_baud() -> u32 {
    9600
}

fn default_timeout_ms() -> u64 {
    500
}

fn default_key_hold_ms() -> u64 {
    20
}

fn default_key_gap_ms() -> u64 {
    20
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            port: default_port(),
            baud: default_baud(),
            addr: 0,
            timeout_ms: default_timeout_ms(),
            key_hold_ms: default_key_hold_ms(),
            key_gap_ms: default_key_gap_ms(),
            tokens: Vec::new(),
        }
    }
}

pub fn default_config_path() -> Result<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return Ok(PathBuf::from(xdg).join("usb-hid-cli").join("config.toml"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return Ok(PathBuf::from(home)
            .join(".config")
            .join("usb-hid-cli")
            .join("config.toml"));
    }
    if let Ok(appdata) = std::env::var("APPDATA")
        && !appdata.trim().is_empty()
    {
        return Ok(PathBuf::from(appdata).join("usb-hid-cli").join("config.toml"));
    }
    bail!("无法定位默认配置目录，请通过 --config 或 USB_HID_CONFIG 指定配置文件路径")
}

pub fn generate_token() -> Result<String> {
    let mut random = [0u8; 32];
    getrandom::fill(&mut random)
        .map_err(|e| anyhow::anyhow!("生成安全随机 Token 失败: {e}"))?;
    Ok(format!("{TOKEN_PREFIX}{}", encode_hex(&random)))
}

pub fn hash_token(raw_token: &str) -> String {
    let digest = Sha256::digest(raw_token.as_bytes());
    encode_hex(&digest)
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// 常量时间字节比较，避免 Token 哈希比对泄露时序信息
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn unique_temp_path(target: &Path) -> Result<PathBuf> {
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix)
        .map_err(|e| anyhow::anyhow!("生成临时文件随机后缀失败: {e}"))?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let tmp_name = format!(".{file_name}.{}.tmp", encode_hex(&suffix));
    Ok(target.with_file_name(tmp_name))
}

impl AppConfig {
    /// 统一配置契约校验（在 load 与 save 共享，避免无效配置落盘或生效）
    pub fn validate(&self) -> Result<()> {
        if self.port.trim().is_empty() {
            bail!("配置文件中的串口路径 port 不能为空");
        }
        if self.baud == 0 {
            bail!("配置文件中的串口波特率 baud 必须大于 0");
        }
        if self.timeout_ms == 0 {
            bail!("配置文件中的串口超时 timeout_ms 必须大于 0");
        }
        for entry in &self.tokens {
            if entry.name.trim().is_empty() {
                bail!("配置文件中存在空名称的 Token 条目");
            }
            let hex = entry.sha256.trim();
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                bail!(
                    "配置文件中 Token {:?} 的 sha256 格式无效（需为 64 位十六进制字符串）",
                    entry.name
                );
            }
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            bail!(
                "配置文件不存在: {}（请先运行 `usb-hid-cli init` 初始化配置与 Token）",
                path.display()
            );
        }
        let content = fs::read_to_string(path)
            .with_context(|| format!("读取配置文件失败: {}", path.display()))?;
        let cfg: Self = toml::from_str(&content)
            .with_context(|| format!("解析配置文件失败: {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// 原子落盘：同目录创建 0600 唯一临时文件 -> write_all -> sync_all -> rename 替换
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        fs::create_dir_all(parent)
            .with_context(|| format!("创建配置目录失败: {}", parent.display()))?;

        let content = toml::to_string_pretty(self).context("序列化配置失败")?;
        let tmp_path = unique_temp_path(path)?;

        let write_result = (|| -> Result<()> {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }

            let mut file = opts
                .open(&tmp_path)
                .with_context(|| format!("创建临时配置文件失败: {}", tmp_path.display()))?;
            file.write_all(content.as_bytes())
                .with_context(|| format!("写入临时配置文件失败: {}", tmp_path.display()))?;
            file.sync_all()
                .with_context(|| format!("刷盘临时配置文件失败: {}", tmp_path.display()))?;
            drop(file);

            fs::rename(&tmp_path, path)
                .with_context(|| format!("原子替换配置文件失败: {}", path.display()))?;

            #[cfg(unix)]
            if let Ok(dir) = File::open(parent) {
                let _ = dir.sync_all();
            }

            Ok(())
        })();

        if write_result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_result
    }

    pub fn add_token(&mut self, name: &str) -> Result<String> {
        let name = name.trim();
        if name.is_empty() {
            bail!("Token 名称不能为空");
        }
        if self.tokens.iter().any(|t| t.name == name) {
            bail!("Token 名称已存在: {name}");
        }
        let raw = generate_token()?;
        let sha256 = hash_token(&raw);
        self.tokens.push(TokenEntry {
            name: name.to_string(),
            sha256,
        });
        Ok(raw)
    }

    pub fn revoke_token(&mut self, name: &str) -> Result<()> {
        let name = name.trim();
        let before = self.tokens.len();
        self.tokens.retain(|t| t.name != name);
        if self.tokens.len() == before {
            bail!("未找到指定名称的 Token: {name}");
        }
        Ok(())
    }

    /// 统一授权校验入口：必须提供有效 Token 才能访问硬件设备
    pub fn authorize<'a>(&'a self, supplied: Option<&str>) -> Result<&'a str> {
        if self.tokens.is_empty() {
            bail!(
                "当前配置中没有任何授权 Token，请先运行 `usb-hid-cli token create --name <名称>`"
            );
        }
        let raw = supplied
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "缺少授权 Token：请通过环境变量 USB_HID_TOKEN 或 --token 提供有效 Token"
                )
            })?;

        let candidate_hash = hash_token(raw);
        let mut matched: Option<&'a str> = None;
        for entry in &self.tokens {
            let stored = entry.sha256.trim().to_ascii_lowercase();
            if constant_time_eq(candidate_hash.as_bytes(), stored.as_bytes()) {
                matched = Some(entry.name.as_str());
            }
        }

        matched.ok_or_else(|| anyhow::anyhow!("Token 授权验证失败：无效的 Token"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn token_lifecycle_and_authorization() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");

        let mut cfg = AppConfig::default();
        let raw_token = cfg.add_token("cli-agent").unwrap();
        assert!(raw_token.starts_with(TOKEN_PREFIX));
        assert_eq!(raw_token.len(), TOKEN_PREFIX.len() + 64);

        // 配置文件中只落盘 SHA-256 哈希，不保存明文
        cfg.save(&cfg_path).unwrap();
        let raw_file = fs::read_to_string(&cfg_path).unwrap();
        assert!(!raw_file.contains(&raw_token));

        let loaded = AppConfig::load(&cfg_path).unwrap();
        assert_eq!(loaded.authorize(Some(&raw_token)).unwrap(), "cli-agent");
        assert!(loaded.authorize(None).is_err());
        assert!(loaded.authorize(Some("")).is_err());
        assert!(loaded.authorize(Some("uhid_invalid")).is_err());

        let mut updated = loaded;
        updated.revoke_token(" cli-agent ").unwrap();
        assert!(updated.authorize(Some(&raw_token)).is_err());
    }

    #[test]
    fn atomic_save_replaces_existing_file_with_0600_and_no_leftover_tmp() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        fs::write(&cfg_path, "old").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o644)).unwrap();
        }

        let mut cfg = AppConfig::default();
        cfg.add_token("t1").unwrap();
        cfg.save(&cfg_path).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let entries: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn duplicate_token_name_is_rejected() {
        let mut cfg = AppConfig::default();
        cfg.add_token("dup").unwrap();
        assert!(cfg.add_token("dup").is_err());
    }

    #[test]
    fn load_rejects_malformed_token_hash() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "port = \"/dev/ttyACM0\"\n[[tokens]]\nname = \"bad\"\nsha256 = \"not-a-valid-hash\"\n",
        )
        .unwrap();
        assert!(AppConfig::load(&cfg_path).is_err());
    }

    #[test]
    fn validate_rejects_invalid_serial_settings() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");

        let bad_baud = AppConfig {
            baud: 0,
            ..Default::default()
        };
        assert!(bad_baud.save(&cfg_path).is_err());

        let bad_timeout = AppConfig {
            timeout_ms: 0,
            ..Default::default()
        };
        assert!(bad_timeout.save(&cfg_path).is_err());

        let bad_port = AppConfig {
            port: "   ".to_string(),
            ..Default::default()
        };
        assert!(bad_port.save(&cfg_path).is_err());
    }
}
