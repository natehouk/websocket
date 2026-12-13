use tw_core::ExchangeId;

/// API credentials. Loaded from the environment only — never from config files.
#[derive(Clone)]
pub struct Credentials {
    pub api_key: String,
    pub api_secret: String,
    pub passphrase: Option<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").field("api_key", &mask(&self.api_key)).finish_non_exhaustive()
    }
}

fn mask(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    if c.len() <= 6 {
        "***".into()
    } else {
        format!("{}***{}", c[..3].iter().collect::<String>(), c[c.len() - 3..].iter().collect::<String>())
    }
}

impl Credentials {
    /// Reads `TW_<EXCHANGE>_API_KEY`, `TW_<EXCHANGE>_API_SECRET` and optional
    /// `TW_<EXCHANGE>_PASSPHRASE`, e.g. `TW_BINANCE_API_KEY`.
    /// Secrets may contain literal `\n` sequences (useful for PEM keys).
    pub fn from_env(ex: ExchangeId) -> Option<Self> {
        let p = format!("TW_{}", ex.as_str().to_ascii_uppercase());
        let key = std::env::var(format!("{p}_API_KEY")).ok().filter(|s| !s.is_empty())?;
        let secret = std::env::var(format!("{p}_API_SECRET")).ok().filter(|s| !s.is_empty())?;
        let passphrase = std::env::var(format!("{p}_PASSPHRASE")).ok().filter(|s| !s.is_empty());
        Some(Self { api_key: key, api_secret: secret.replace("\\n", "\n"), passphrase })
    }

    pub fn env_var_names(ex: ExchangeId) -> [String; 3] {
        let p = format!("TW_{}", ex.as_str().to_ascii_uppercase());
        [format!("{p}_API_KEY"), format!("{p}_API_SECRET"), format!("{p}_PASSPHRASE")]
    }
}
