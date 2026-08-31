export type DetectionState =
  | { kind: "idle" }
  | { kind: "unfound"; title: string }
  | { kind: "watching"; title: string; episode: number | null; currentTime: number; duration: number };

export type View =
  | "anime-list"
  | "sync-conflicts"
  | "history"
  | "statistics"
  | "search"
  | "seasons"
  | "settings"
  | "connections"
  | "extensions"
  | "jobs";

interface NavItem {
  id: View;
  label: string;
}

interface NavGroup {
  label: string;
  items: NavItem[];
}

export const NAV_GROUPS: NavGroup[] = [
  {
    label: "Library",
    items: [
      { id: "anime-list", label: "Anime List" },
      { id: "sync-conflicts", label: "Sync Issues" },
      { id: "history", label: "History" },
      { id: "statistics", label: "Statistics" },
    ],
  },
  {
    label: "Discover",
    items: [
      { id: "search", label: "Search" },
      { id: "seasons", label: "Seasons" },
    ],
  },
  {
    label: "System",
    items: [
      { id: "settings", label: "Settings" },
      { id: "connections", label: "Sync Websites" },
      { id: "extensions", label: "Extensions" },
      { id: "jobs", label: "Jobs" },
    ],
  },
];

interface SidebarProps {
  active: View;
  onNavigate: (view: View) => void;
  detection: DetectionState;
}

function formatTime(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return "0:00";
  const total = Math.floor(seconds);
  const minutes = Math.floor(total / 60);
  const secs = total % 60;
  return `${minutes}:${secs.toString().padStart(2, "0")}`;
}

function DetectionHeader({ detection }: { detection: DetectionState }) {
  if (detection.kind === "idle") {
    return <h1 className="sidebar-title sidebar-title-idle">Nothing Detected</h1>;
  }
  if (detection.kind === "unfound") {
    return (
      <div className="sidebar-title sidebar-title-unfound" title={detection.title}>
        <span className="sidebar-title-label">Unfound Anime</span>
        <span className="sidebar-title-value">{detection.title}</span>
      </div>
    );
  }
  return (
    <div className="sidebar-title sidebar-title-watching" title={detection.title}>
      <span className="sidebar-title-value">{detection.title}</span>
      <span className="sidebar-title-meta">
        {detection.episode !== null && (
          <span className="sidebar-title-episode">Episode {detection.episode}</span>
        )}
        <span className="sidebar-title-time">
          {formatTime(detection.currentTime)} / {formatTime(detection.duration)}
        </span>
      </span>
    </div>
  );
}

function Sidebar({ active, onNavigate, detection }: SidebarProps) {
  return (
    <nav className="sidebar">
      <DetectionHeader detection={detection} />
      {NAV_GROUPS.map((group) => (
        <div className="sidebar-group" key={group.label}>
          <span className="sidebar-group-label">{group.label}</span>
          {group.items.map((item) => (
            <button
              key={item.id}
              className={
                item.id === active ? "sidebar-item sidebar-item-active" : "sidebar-item"
              }
              onClick={() => onNavigate(item.id)}
            >
              {item.label}
            </button>
          ))}
        </div>
      ))}
    </nav>
  );
}

export default Sidebar;
