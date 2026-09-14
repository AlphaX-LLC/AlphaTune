# Hosting Custom INI Definitions & rusEFI Signature Matching

This guide explains how LibreTune fetches and indexes ECU definition (`.ini`) files, how to configure custom rusEFI signatures with custom branch/board handles, and how to host and point LibreTune to custom INI repositories.

---

## 1. Architecture Overview

LibreTune resolves ECU definitions through two mechanisms:
1. **Local INI Repository (`IniRepository`)**: Scans and indexes `.ini` files in the user's local application data directory.
2. **Online INI Repository (`OnlineIniRepository`)**: Searches upstream repositories (GitHub / REST API endpoints) when creating projects, connecting to an ECU, or encountering a firmware signature mismatch.

### Local Definitions Directory
* **Linux**: `~/.local/share/LibreTune/definitions/`
* **macOS**: `~/Library/Application Support/LibreTune/definitions/`
* **Windows**: `%APPDATA%\LibreTune\definitions\`

---

## 2. rusEFI Signatures & Custom Handles

rusEFI signatures follow a hierarchical token format:
```text
rusEFI <branch/feature-handle>.<build-date>.<board-or-vehicle-handle>.<build-hash-or-uid>
```

### Example Signature
```text
rusEFI alphax-engine-ccm-split.2026.08.22.alphax-s550.1626071442
```

### How LibreTune Evaluates This Signature
* **ECU Classification (`EcuType::detect`)**:
  Case-insensitive detection finds `"rusefi"`, activating full rusEFI features:
  * Text-based console (`send_console_command` / Console tab)
  * High-speed binary protocol with CRC32 framing
  * High-speed tooth and composite loggers
* **Signature Matching (`compare_signatures_with_prefix`)**:
  1. **Exact Match**: Direct equality or matching `signaturePrefix`.
  2. **Prefix Match**: Matches `signaturePrefix` even across different build dates and commit hashes.
  3. **Suffix Match**: If both ECU and INI end with matching numeric/alphanumeric hashes (`> 6` characters), it is treated as an exact match.
  4. **Partial Match**: Substring and board keyword matches (e.g. `alphax-s550`, `rusefi`).

---

## 3. Formatting Your Custom `.ini` File

Configure the `[MegaTune]` and `[TunerStudio]` headers in your INI:

```ini
[MegaTune]
  MTversion = 2.25

[TunerStudio]
  queryCommand = "S"
  signature = "rusEFI alphax-engine-ccm-split.2026.08.22.alphax-s550.1626071442"
  signaturePrefix = "rusEFI alphax-engine-ccm-split"
```

> **Tip**: Setting `signaturePrefix = "rusEFI alphax-engine-ccm-split"` ensures firmware updates built on subsequent dates (e.g., `2026.08.25...`) continue to connect cleanly without prompting signature mismatch warnings.

### INI Filename Convention
Name the file after your board or handle:
```text
rusefi_alphax-s550.ini
```
*(or `rusefi_alphax_engine_ccm_split_s550.ini`)*

LibreTune indexes and filters definitions by filename and signature substrings.

---

## 4. Hosting Custom INI Files

### Option A: Host on GitHub (Recommended)

LibreTune's online client queries the GitHub Contents API (`GET /repos/{owner}/{repo}/contents/{path}`).

1. Create a GitHub repository (e.g. `AlphaX-LLC/AlphaX-ECU-Definitions`) and store your `.ini` files in a folder (e.g. `/definitions` or `/tunerstudio`).
2. Add your repository as an upstream source in `crates/libretune-core/src/project/online_repository.rs`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IniSource {
    Speeduino,
    RusEFI,
    Fome,
    AlphaX,
    Custom,
}

impl IniSource {
    pub fn online_sources() -> &'static [IniSource] {
        &[IniSource::AlphaX, IniSource::Speeduino, IniSource::RusEFI, IniSource::Fome]
    }

    pub fn github_api_url(&self) -> Option<&'static str> {
        match self {
            IniSource::AlphaX => {
                Some("https://api.github.com/repos/AlphaX-LLC/AlphaX-ECU-Definitions/contents/definitions")
            }
            IniSource::Speeduino => {
                Some("https://api.github.com/repos/noisymime/speeduino/contents/reference")
            }
            IniSource::RusEFI => {
                Some("https://api.github.com/repos/rusefi/rusefi/contents/firmware/tunerstudio")
            }
            IniSource::Fome => {
                Some("https://api.github.com/repos/FOME-Tech/fome-fw/contents/firmware/tunerstudio")
            }
            IniSource::Custom => None,
        }
    }

    pub fn raw_url_prefix(&self) -> Option<&'static str> {
        match self {
            IniSource::AlphaX => {
                Some("https://raw.githubusercontent.com/AlphaX-LLC/AlphaX-ECU-Definitions/master/definitions")
            }
            // ...
            IniSource::Custom => None,
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            IniSource::AlphaX => "AlphaX",
            IniSource::Speeduino => "Speeduino",
            IniSource::RusEFI => "rusEFI",
            IniSource::Fome => "FOME",
            IniSource::Custom => "Custom",
        }
    }
}
```

3. In `crates/libretune-app/src-tauri/src/commands/online_ini.rs`, map the source string in `download_ini`:

```rust
let source_enum = match source.to_lowercase().as_str() {
    "alphax" => IniSource::AlphaX,
    "speeduino" => IniSource::Speeduino,
    "rusefi" => IniSource::RusEFI,
    "fome" => IniSource::Fome,
    _ => IniSource::Custom,
};
```

---

### Option B: Host on a Custom Web / REST API Server

If hosting outside GitHub (e.g., Nginx, Caddy, Cloudflare Workers, Node.js, Python), your server must return a JSON list matching GitHub's `contents` format:

```json
[
  {
    "name": "rusefi_alphax-s550.ini",
    "path": "rusefi_alphax-s550.ini",
    "size": 54210,
    "download_url": "https://definitions.alphax.example.com/inis/rusefi_alphax-s550.ini",
    "type": "file"
  }
]
```

Set the endpoint in `github_api_url()` to your custom server URL (`https://definitions.alphax.example.com/api/inis`).

---

### Option C: Local / Network Sync (No Code Changes Required)

To distribute INIs without code modifications:
1. Copy or symlink your `.ini` files into the platform's definition directory:
   * **Linux**: `~/.local/share/LibreTune/definitions/`
   * **macOS**: `~/Library/Application Support/LibreTune/definitions/`
   * **Windows**: `%APPDATA%\LibreTune\definitions\`
2. Keep the folder synchronized using `git pull`, `rsync`, or cloud sync (Nextcloud, Dropbox, Syncthing).
3. Alternatively, import them via **Settings → ECU Definitions → Import ECU Definition** in the UI.

---

## 5. Testing & Verification

1. **Verify Online Search**:
   * Open the app and select **Tools → Search for INI Online** (or trigger a signature mismatch).
   * Confirm your custom INI appears in the search list and downloads successfully.
2. **Verify Auto-Matching**:
   * Connect an ECU broadcasting `rusEFI alphax-engine-ccm-split.2026.08.22.alphax-s550.1626071442`.
   * LibreTune will match `rusefi_alphax-s550.ini` and establish full telemetry and tuning communication.
