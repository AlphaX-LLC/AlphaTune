import { useState, useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { FolderOpen, Wrench, RefreshCw, Cpu, FileText, Cable, Info } from "lucide-react";
import { Dialog, Button } from "../common";
import "./NewProjectDialog.css";

interface IniEntry {
  id: string;
  name: string;
  signature: string;
  path: string;
}

export interface PowerFcPlatform {
  id: string;
  name: string;
  description: string;
  has_trailing: boolean;
}

interface NewProjectDialogProps {
  isOpen: boolean;
  onClose: () => void;
  inis: IniEntry[];
  onIniImported?: (entry: IniEntry) => void;
  onCreateProject: (name: string, iniId: string, tunePath?: string | null) => Promise<boolean>;
  onImportTune: (tunePath: string) => void;
  onGenerateBaseMap: () => void;
}

type Step = "select-ini" | "choose-tune";

export default function NewProjectDialog({
  isOpen,
  onClose,
  inis,
  onIniImported,
  onCreateProject,
  onImportTune,
  onGenerateBaseMap,
}: NewProjectDialogProps) {
  const [step, setStep] = useState<Step>("select-ini");
  const [projectName, setProjectName] = useState("");
  const [selectedIni, setSelectedIni] = useState("");
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState("");
  const [browsing, setBrowsing] = useState(false);

  // Power FC mode states
  const [ecuMode, setEcuMode] = useState<string>("ini");
  const [powerfcTab, setPowerfcTab] = useState<"offline" | "download">("offline");
  const [powerfcPlatforms, setPowerfcPlatforms] = useState<PowerFcPlatform[]>([]);
  const [selectedPlatform, setSelectedPlatform] = useState<string>("3S-GTE");
  const [powerfcTuneSource, setPowerfcTuneSource] = useState<"base" | "dat">("dat");
  const [selectedDatPath, setSelectedDatPath] = useState<string>("");
  const [selectedDatName, setSelectedDatName] = useState<string>("");
  const [serialPorts, setSerialPorts] = useState<string[]>([]);
  const [selectedPort, setSelectedPort] = useState<string>("");
  const [refreshingPorts, setRefreshingPorts] = useState(false);

  // Fetch settings & platforms on open
  useEffect(() => {
    if (isOpen) {
      setStep("select-ini");
      setProjectName("");
      setSelectedIni("");
      setCreating(false);
      setError("");
      setBrowsing(false);
      setSelectedDatPath("");
      setSelectedDatName("");
      setPowerfcTuneSource("base");

      // Load ECU mode setting
      invoke<{ ecu_mode?: string }>("get_settings")
        .then((settings) => {
          if (settings.ecu_mode === "powerfc") {
            setEcuMode("powerfc");
          } else {
            setEcuMode("ini");
          }
        })
        .catch(() => setEcuMode("ini"));

      // Load Power FC platform definitions
      invoke<PowerFcPlatform[]>("get_powerfc_platforms")
        .then((platforms) => {
          setPowerfcPlatforms(platforms);
          if (platforms.length > 0 && !selectedPlatform) {
            setSelectedPlatform(platforms[0].id);
          }
        })
        .catch((e) => console.warn("Could not load Power FC platforms:", e));

      // Load serial ports
      refreshPorts();
    }
  }, [isOpen]);

  async function refreshPorts() {
    setRefreshingPorts(true);
    try {
      const ports = await invoke<string[]>("get_serial_ports");
      setSerialPorts(ports);
      if (ports.length > 0 && !selectedPort) {
        setSelectedPort(ports[0]);
      }
    } catch (e) {
      console.warn("Failed to list serial ports:", e);
    } finally {
      setRefreshingPorts(false);
    }
  }

  async function handleCreate() {
    if (!projectName.trim()) return;
    setError("");

    if (ecuMode === "powerfc") {
      if (!selectedPlatform) {
        setError("Please select a Power FC vehicle platform");
        return;
      }
      if (powerfcTuneSource === "dat" && !selectedDatPath) {
        setError("Please select a .dat calibration file to import");
        return;
      }

      setCreating(true);
      try {
        const iniId = `powerfc:${selectedPlatform}`;
        const tunePath = powerfcTuneSource === "dat" ? selectedDatPath : null;
        const success = await onCreateProject(projectName.trim(), iniId, tunePath);
        if (success) {
          onClose();
        }
      } catch (e) {
        setError(`Failed to create Power FC project: ${e}`);
      } finally {
        setCreating(false);
      }
      return;
    }

    // Standard INI based ECU
    if (!selectedIni) return;
    setCreating(true);
    try {
      const success = await onCreateProject(projectName.trim(), selectedIni, null);
      if (success) {
        setStep("choose-tune");
      }
    } catch (e) {
      setError(`Failed to create project: ${e}`);
    } finally {
      setCreating(false);
    }
  }

  async function handleBrowseIni() {
    setBrowsing(true);
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: "INI Definition", extensions: ["ini"] }],
      });
      if (selected && typeof selected === "string") {
        const entry = await invoke<IniEntry>("import_ini", { sourcePath: selected });
        onIniImported?.(entry);
        setSelectedIni(entry.id);
      }
    } catch (e) {
      setError(`Failed to import INI: ${e}`);
    } finally {
      setBrowsing(false);
    }
  }

  async function handleBrowseDat() {
    try {
      const selected = await open({
        multiple: false,
        filters: [
          { name: "Power FC Calibration", extensions: ["dat"] },
          { name: "All Files", extensions: ["*"] },
        ],
      });
      if (selected && typeof selected === "string") {
        setSelectedDatPath(selected);
        const name = selected.replace(/\\/g, "/").split("/").pop() || selected;
        setSelectedDatName(name);
        setPowerfcTuneSource("dat");

        try {
          const info = await invoke<{ platform: string; version: string }>("import_powerfc_dat", { path: selected });
          if (info.platform) {
            const match = powerfcPlatforms.find(
              (p) =>
                info.platform.toLowerCase().includes(p.id.toLowerCase()) ||
                p.name.toLowerCase().includes(info.platform.toLowerCase())
            );
            if (match) setSelectedPlatform(match.id);
          }
        } catch {
          /* non-fatal */
        }

        if (!projectName.trim()) {
          const baseName = name.replace(/\.dat$/i, "");
          setProjectName(baseName);
        }
      }
    } catch (e) {
      console.warn("Failed to browse for .dat file:", e);
    }
  }

  async function handleConnectAndDownload() {
    if (!projectName.trim()) {
      setError("Please enter a project name");
      return;
    }
    if (!selectedPort) {
      setError("Please select a serial port");
      return;
    }
    setCreating(true);
    setError("");
    try {
      await invoke("create_powerfc_project_from_ecu", {
        name: projectName.trim(),
        portName: selectedPort,
      });
      onClose();
    } catch (e) {
      setError(typeof e === "string" ? e : (e as Error).message || String(e));
    } finally {
      setCreating(false);
    }
  }

  async function handleImportTune() {
    try {
      const path = await open({
        multiple: false,
        filters: [
          { name: "Tune Files", extensions: ["msq", "xml"] },
          { name: "All Files", extensions: ["*"] },
        ],
      });
      if (path && typeof path === "string") {
        onImportTune(path);
        onClose();
      }
    } catch (e) {
      console.error("Error browsing for tune:", e);
    }
  }

  function handleGenerateBaseMap() {
    onGenerateBaseMap();
    onClose();
  }

  function handleSkip() {
    onClose();
  }

  if (!isOpen) return null;

  const isPowerFc = ecuMode === "powerfc";
  const canCreate = isPowerFc
    ? powerfcTab === "offline"
      ? projectName.trim().length > 0 && !!selectedPlatform && (powerfcTuneSource === "base" || !!selectedDatPath)
      : projectName.trim().length > 0 && !!selectedPort
    : projectName.trim().length > 0 && !!selectedIni;

  const title = isPowerFc
    ? "Connect ECU / New Project — Apexi Power FC"
    : step === "select-ini"
    ? "New Project"
    : "Project Created";

  const currentPlatformInfo = powerfcPlatforms.find((p) => p.id === selectedPlatform);

  return (
    <Dialog
      open={isOpen}
      onClose={onClose}
      title={title}
      size="md"
      className="new-project-dialog"
      closeOnBackdrop={!creating && !browsing}
      closeOnEscape={!creating && !browsing}
    >
      <Dialog.Body className="new-project-content">
        {/* Power FC Project Setup Flow */}
        {isPowerFc ? (
          <>
            <div className="mode-badge">
              <Cpu size={14} />
              Apexi Power FC Protocol Mode
            </div>

            {/* Action Tabs: Offline Calibration vs Live Connect & Download */}
            <div className="powerfc-action-tabs">
              <button
                type="button"
                className={`powerfc-action-tab ${powerfcTab === "offline" ? "active" : ""}`}
                onClick={() => setPowerfcTab("offline")}
              >
                <FileText size={16} />
                Import Calibration (.dat / Base)
              </button>
              <button
                type="button"
                className={`powerfc-action-tab ${powerfcTab === "download" ? "active" : ""}`}
                onClick={() => setPowerfcTab("download")}
              >
                <Cable size={16} />
                Connect & Download from ECU
              </button>
            </div>

            {powerfcTab === "offline" ? (
              <>
                <p className="dialog-subtitle">
                  Work offline with a calibration file or OEM base map. No ECU connection required.
                </p>

                {/* Project name */}
                <div className="field-group">
                  <label className="field-label">Project Name</label>
                  <input
                    type="text"
                    className="name-input"
                    value={projectName}
                    onChange={(e) => setProjectName(e.target.value)}
                    placeholder="e.g. My 3S-GTE Power FC Build"
                    autoFocus
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && canCreate) handleCreate();
                    }}
                  />
                </div>

                {/* Initial Calibration Source */}
                <div className="field-group">
                  <label className="field-label">Calibration Source</label>
                  <div className="powerfc-radio-group">
                    <label
                      className={`powerfc-radio-option ${powerfcTuneSource === "dat" ? "selected" : ""}`}
                      onClick={() => {
                        setPowerfcTuneSource("dat");
                        if (!selectedDatPath) handleBrowseDat();
                      }}
                    >
                      <input
                        type="radio"
                        name="powerfcTuneSource"
                        checked={powerfcTuneSource === "dat"}
                        onChange={() => setPowerfcTuneSource("dat")}
                      />
                      <div className="powerfc-radio-text">
                        <span className="powerfc-radio-title">Import FC-Edit .dat File</span>
                        <span className="powerfc-radio-sub">
                          Load an existing tune file from dyno session or FC-Edit export
                        </span>
                      </div>
                    </label>

                    <label
                      className={`powerfc-radio-option ${powerfcTuneSource === "base" ? "selected" : ""}`}
                      onClick={() => setPowerfcTuneSource("base")}
                    >
                      <input
                        type="radio"
                        name="powerfcTuneSource"
                        checked={powerfcTuneSource === "base"}
                        onChange={() => setPowerfcTuneSource("base")}
                      />
                      <div className="powerfc-radio-text">
                        <span className="powerfc-radio-title">Start from Factory Base Map</span>
                        <span className="powerfc-radio-sub">
                          Authentic baseline Apexi fuel and ignition maps for {currentPlatformInfo?.name || "selected engine"}
                        </span>
                      </div>
                    </label>
                  </div>

                  {powerfcTuneSource === "dat" && (
                    <div className="file-picked-row">
                      <span className="file-picked-name">
                        {selectedDatName || "No file selected"}
                      </span>
                      <Button variant="secondary" size="sm" onClick={handleBrowseDat}>
                        Browse .dat...
                      </Button>
                    </div>
                  )}
                </div>

                {/* Platform selection */}
                <div className="field-group">
                  <label className="field-label">Engine / Vehicle Platform</label>
                  <select
                    className="ini-select"
                    value={selectedPlatform}
                    onChange={(e) => setSelectedPlatform(e.target.value)}
                  >
                    {powerfcPlatforms.map((plat) => (
                      <option key={plat.id} value={plat.id}>
                        {plat.name}
                      </option>
                    ))}
                  </select>
                  {currentPlatformInfo && (
                    <div className="platform-desc">
                      {currentPlatformInfo.description}
                      {currentPlatformInfo.has_trailing && " • Rotary dual spark (Leading & Trailing ignition maps)"}
                    </div>
                  )}
                </div>

                <div className="powerfc-info-box">
                  <Info size={16} />
                  <span>No ECU hardware connection required. You can connect to your ECU at any time later.</span>
                </div>
              </>
            ) : (
              <>
                <p className="dialog-subtitle">
                  Connect to your Apexi Power FC via FC-Box and download the active tune from the ECU ROM.
                </p>

                {/* Project name */}
                <div className="field-group">
                  <label className="field-label">Project Name</label>
                  <input
                    type="text"
                    className="name-input"
                    value={projectName}
                    onChange={(e) => setProjectName(e.target.value)}
                    placeholder="e.g. Live_PowerFC_Tune"
                    autoFocus
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && canCreate) handleConnectAndDownload();
                    }}
                  />
                </div>

                {/* Serial Port & Connection info */}
                <div className="field-group">
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <label className="field-label">Serial Communication Port</label>
                    <span className="baud-badge">57600 baud (FC-Box / Datalogit)</span>
                  </div>
                  <div className="ini-select-row">
                    <select
                      className="ini-select"
                      value={selectedPort}
                      onChange={(e) => setSelectedPort(e.target.value)}
                    >
                      {serialPorts.length > 0 ? (
                        serialPorts.map((p) => (
                          <option key={p} value={p}>
                            {p}
                          </option>
                        ))
                      ) : (
                        <option value="">No serial ports detected</option>
                      )}
                    </select>
                    <button
                      className="browse-ini-btn"
                      onClick={refreshPorts}
                      disabled={refreshingPorts}
                      title="Refresh available COM / USB serial ports"
                    >
                      <RefreshCw size={14} className={refreshingPorts ? "spin" : ""} />
                    </button>
                  </div>
                </div>

                <div className="powerfc-info-box">
                  <Info size={16} />
                  <span>Ensure your FC-Box interface cable is plugged in and the vehicle ignition is switched to ON.</span>
                </div>
              </>
            )}

            {error && <div className="error-msg">{error}</div>}
          </>
        ) : (
          /* Standard INI Flow */
          <>
            {step === "select-ini" && (
              <>
                <p className="dialog-subtitle">
                  Select an ECU definition (INI) and name your project.
                </p>

                <div className="field-group">
                  <label className="field-label">ECU Definition (INI)</label>
                  <div className="ini-select-row">
                    {inis.length > 0 ? (
                      <select
                        className="ini-select"
                        value={selectedIni}
                        onChange={(e) => setSelectedIni(e.target.value)}
                      >
                        <option value="">Select ECU definition...</option>
                        {inis.map((ini) => (
                          <option key={ini.id} value={ini.id}>
                            {ini.name} — {ini.signature}
                          </option>
                        ))}
                      </select>
                    ) : (
                      <div className="no-ini-placeholder">
                        No INI files found — browse to import one
                      </div>
                    )}
                    <button
                      className="browse-ini-btn"
                      onClick={handleBrowseIni}
                      disabled={browsing}
                      title="Browse for an INI definition file"
                    >
                      {browsing ? "..." : "Browse..."}
                    </button>
                  </div>
                </div>

                {/* Project name */}
                <div className="field-group">
                  <label className="field-label">Project Name</label>
                  <input
                    type="text"
                    className="name-input"
                    value={projectName}
                    onChange={(e) => setProjectName(e.target.value)}
                    placeholder="e.g. My SR20 Build"
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && canCreate) handleCreate();
                    }}
                  />
                </div>

                {error && <div className="error-msg">{error}</div>}
              </>
            )}

            {step === "choose-tune" && (
              <>
                <p className="dialog-subtitle">How would you like to start your tune?</p>

                <div className="tune-choice-cards">
                  <button className="tune-choice-card" onClick={handleImportTune}>
                    <span className="choice-icon">
                      <FolderOpen size={32} />
                    </span>
                    <span className="choice-label">Import Existing Tune</span>
                    <span className="choice-desc">
                      Load an existing .msq or .xml tune file into this project
                    </span>
                  </button>

                  <button className="tune-choice-card" onClick={handleGenerateBaseMap}>
                    <span className="choice-icon">
                      <Wrench size={32} />
                    </span>
                    <span className="choice-label">Generate Base Map</span>
                    <span className="choice-desc">
                      Create a safe starting tune from your engine specifications
                    </span>
                  </button>
                </div>
              </>
            )}
          </>
        )}
      </Dialog.Body>

      <Dialog.Footer>
        {isPowerFc ? (
          <>
            <Button variant="secondary" onClick={onClose} disabled={creating}>
              Cancel
            </Button>
            {powerfcTab === "offline" ? (
              <Button variant="primary" onClick={handleCreate} disabled={!canCreate || creating}>
                {creating ? "Creating..." : "Create Project"}
              </Button>
            ) : (
              <Button variant="primary" onClick={handleConnectAndDownload} disabled={!canCreate || creating}>
                {creating ? "Connecting & Downloading..." : "Connect & Download"}
              </Button>
            )}
          </>
        ) : step === "select-ini" ? (
          <>
            <Button variant="secondary" onClick={onClose}>
              Cancel
            </Button>
            <Button variant="primary" onClick={handleCreate} disabled={!canCreate || creating}>
              {creating ? "Creating..." : "Create Project"}
            </Button>
          </>
        ) : (
          <Button variant="secondary" onClick={handleSkip}>
            Skip — start with default values
          </Button>
        )}
      </Dialog.Footer>
    </Dialog>
  );
}
