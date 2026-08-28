export type View =
  | "anime-list"
  | "sync-conflicts"
  | "history"
  | "statistics"
  | "search"
  | "seasons"
  | "settings"
  | "connections"
  | "extensions";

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
    ],
  },
];

interface SidebarProps {
  active: View;
  onNavigate: (view: View) => void;
}

function Sidebar({ active, onNavigate }: SidebarProps) {
  return (
    <nav className="sidebar">
      <h1 className="sidebar-title">OtakuMesh</h1>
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
