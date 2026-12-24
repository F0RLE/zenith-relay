import type { ComponentType, ReactNode, SVGProps } from "react";

export type IconProps = SVGProps<SVGSVGElement>;
export type IconComponent = ComponentType<IconProps>;

/** Shared functional glyphs. Keep the factory pure so each client ships only its own set. */
/* @__NO_SIDE_EFFECTS__ */
function glyph(name: string, geometry: ReactNode): IconComponent {
  function Icon({ className, ...props }: IconProps) {
    const labelled = !!(props["aria-label"] || props["aria-labelledby"]);
    return <svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"
      viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.5"
      strokeLinecap="round" strokeLinejoin="round" focusable="false"
      aria-hidden={labelled ? undefined : true} role={labelled ? "img" : undefined}
      {...props} className={["relay-icon", className].filter(Boolean).join(" ")}
      data-icon={name}>{geometry}</svg>;
  }
  Icon.displayName = `RelayIcon(${name})`;
  return Icon;
}

// Navigation: open, architectural shapes echo the brand without repeating its mark.
export const LayoutDashboard = glyph("overview", <>
  <rect x="2.5" y="2.5" width="15" height="15" rx="3" />
  <path d="M8 2.5v15M8 8h9.5" />
</>);
export const Activity = glyph("requests", <>
  <path d="M3 5h10m-3-3 3 3-3 3M17 15H7m3-3-3 3 3 3M3 11h2m10-2h2" />
</>);
export const ChartColumn = glyph("usage", <path d="M3 3v13a1 1 0 0 0 1 1h13M7.5 13V9m4 4V3.5m4 9.5V7" />);
export const GroupByPlan = glyph("group-by-plan", <path d="M4 3.5V15a1.5 1.5 0 0 0 1.5 1.5H7M4 6.5h3m3-2h7v4h-7zM10 12.5h7v4h-7z" />);
export const ListChecks = glyph("setup", <path d="m2.5 5.5 1.5 1.5 3-3m3.5 1.5h7m-15 9 1.5 1.5 3-3m3.5 1.5h7" />);
export const Models = glyph("models", <>
  <rect x="2.5" y="2.5" width="6" height="6" rx="1.5" />
  <rect x="11.5" y="11.5" width="6" height="6" rx="1.5" />
  <path d="M12 3h3a2 2 0 0 1 2 2v3M3 12v3a2 2 0 0 0 2 2h3" />
</>);
export const KeyRound = glyph("key", <>
  <circle cx="6.5" cy="8.5" r="4" />
  <path d="m9.5 11.5 5.5 5.5h2v-3l-2-2m-2 3 2-2" />
  <circle cx="5.5" cy="7.5" r=".75" fill="currentColor" stroke="none" />
</>);
export const Wallet = glyph("wallet", <>
  <path d="M16.5 6V4.5a2 2 0 0 0-2-2h-10a2 2 0 0 0 0 4h12v10h-12a2 2 0 0 1-2-2v-10" />
  <path d="M17.5 9.5h-4a2 2 0 0 0 0 4h4z" />
</>);
export const DollarSign = glyph("dollar", <path d="M10 2.5v15m4-12h-6a2.25 2.25 0 0 0 0 4.5h4a2.25 2.25 0 0 1 0 4.5H6" />);
export const Settings = glyph("settings", <>
  <path d="M3 5h5m4 0h5M3 15h5m4 0h5M10 2.5v5M10 12.5v5M3 10h2m4 0h8M7 7.5v5" />
</>);
export const Link = glyph("connection", <>
  <path d="M12 14l-2.8 2.8a4.24 4.24 0 0 1-6-6L6 8M7.5 12.5 10 10" />
  <path stroke="currentColor" d="m8 6 2.8-2.8a4.24 4.24 0 0 1 6 6L14 12M10 10l2.5-2.5" />
</>);
export const Plug = glyph("access", <path d="M7 2v4m6-4v4M4 6h12v3a5 5 0 0 1-5 5H9a5 5 0 0 1-5-5zM10 14v4" />);
export const Network = glyph("proxy", <>
  <rect x="8" y="2.5" width="4" height="4" rx="1" />
  <rect x="2.5" y="13.5" width="4" height="4" rx="1" />
  <rect x="13.5" y="13.5" width="4" height="4" rx="1" />
  <path d="M10 6.5v4m-5.5 3v-3h11v3" />
</>);
export const Globe = glyph("connection-check", <>
  <circle cx="10" cy="10" r="7.5" />
  <ellipse cx="10" cy="10" rx="3.3" ry="7.5" />
  <path d="M2.5 10h15" />
</>);
export const Cloud = glyph("provider", <path d="M5 15.5a4 4 0 0 1-.5-8A5 5 0 0 1 14 6a4.8 4.8 0 0 1 1 9.5Z" />);
export const Server = glyph("api-source", <><rect x="2.5" y="2.5" width="15" height="6" rx="1.5" /><rect x="2.5" y="11.5" width="15" height="6" rx="1.5" /><path d="M5.5 5.5h.5m-.5 9h.5" /></>);
export const Pencil = glyph("edit", <><path d="m12.5 3.5 4 4M3 13l9.8-9.8a2.8 2.8 0 0 1 4 4L7 17l-4 1Z" /><path d="m3 13 4 4" /></>);
export const Layers = glyph("pool", <path d="m10 2 7.5 4-7.5 4-7.5-4zM2.5 10l7.5 4 7.5-4M2.5 14l7.5 4 7.5-4" />);
export const LayoutGrid = glyph("applications", <>
  <rect x="2.5" y="2.5" width="6" height="6" rx="1.5" /><rect x="11.5" y="2.5" width="6" height="6" rx="1.5" />
  <rect x="2.5" y="11.5" width="6" height="6" rx="1.5" /><rect x="11.5" y="11.5" width="6" height="6" rx="1.5" />
</>);
export const Users = glyph("users", <>
  <circle cx="7.5" cy="6" r="3" />
  <path d="M2 17v-1a5.5 5.5 0 0 1 11 0v1M13 3.5a3 3 0 0 1 0 5.5m2 3a4.5 4.5 0 0 1 3 4.2v.8" />
</>);
export const UserRound = glyph("user", <>
  <circle cx="10" cy="6" r="3.5" />
  <path d="M3.5 17.5v-1a5 5 0 0 1 5-5h3a5 5 0 0 1 5 5v1" />
</>);
const shieldOutline = "M10 2 3 4.5v5c0 4 3.5 6.8 7 8.5 3.5-1.7 7-4.5 7-8.5v-5z";
export const Shield = glyph("protection", <path d={shieldOutline} />);
export const ShieldCheck = glyph("security", <path d={`${shieldOutline}M6.5 9.5 9 12l4.5-5`} />);
export const ShieldAlert = glyph("security-warning", <path d={`${shieldOutline}M10 6v4m0 3v.1`} />);
export const Lock = glyph("locked", <>
  <rect x="3.5" y="8" width="13" height="9.5" rx="2" /><path d="M6.5 8V6a3.5 3.5 0 0 1 7 0v2M10 12v1.5" />
</>);
export const Laptop = glyph("device", <path d="M3.5 13V5A1.5 1.5 0 0 1 5 3.5h10A1.5 1.5 0 0 1 16.5 5v8m-13 0h13l1.5 3H2z" />);
export const Monitor = glyph("computer", <>
  <rect x="2.5" y="3.5" width="15" height="10" rx="1.5" /><path d="M10 13.5v3m-4 0h8" />
</>);
export const Smartphone = glyph("phone", <>
  <rect x="5.5" y="2.5" width="9" height="15" rx="2" /><path d="M9 14.5h2" />
</>);
export const LogIn = glyph("sign-in", <path d="M12 3h5v14h-5M3 10h10m-4-4 4 4-4 4" />);
export const LogOut = glyph("sign-out", <>
  <path d="M8 3H4.5A1.5 1.5 0 0 0 3 4.5v11A1.5 1.5 0 0 0 4.5 17H8M8 10h10m-3.5-3.5L18 10l-3.5 3.5" />
</>);
export const FileText = glyph("notes", <path d="M11.5 2.5H5A1.5 1.5 0 0 0 3.5 4v12A1.5 1.5 0 0 0 5 17.5h10a1.5 1.5 0 0 0 1.5-1.5V7.5l-5-5Zm0 0v5h5M7 10.5h6M7 14h6" />);
export const TextFormat = glyph("text-format", <path d="M4 6V4h12v2M10 4v12m-3 0h6" />);
export const ImageFormat = glyph("image-format", <>
  <rect x="2.5" y="3.5" width="15" height="13" rx="2" />
  <circle cx="7" cy="8" r="1.25" /><path d="m3.5 15 4-4 2.5 2.5 3.5-4 3.5 4" />
</>);
export const AudioFormat = glyph("audio-format", <path d="M3 8.5v3m3-6v9m4-12v15m4-12v9m3-6v3" />);
export const VideoFormat = glyph("video-format", <>
  <rect x="2.5" y="4" width="15" height="12" rx="2.5" /><path d="m8 7 5 3-5 3z" />
</>);
export const Eye = glyph("show", <><path d="M2 10C4 6.5 6.7 5 10 5s6 1.5 8 5c-2 3.5-4.7 5-8 5s-6-1.5-8-5Z" /><circle cx="10" cy="10" r="2" /></>);
export const EyeOff = glyph("hide", <path d="M3 3l14 14M8 5.2c.6-.1 1.3-.2 2-.2 3.3 0 6 1.5 8 5a12 12 0 0 1-2 2.6M5.2 6.8A13 13 0 0 0 2 10c2 3.5 4.7 5 8 5 1 0 2-.2 3-.5" />);

// Utilities and actions use the same optical weight as the navigation.
export const Menu = glyph("menu", <path d="M3 5h14M3 10h10M3 15h14" />);
export const X = glyph("close", <path d="m5 5 10 10M15 5 5 15" />);
export const Plus = glyph("add", <path d="M10 3.5v13M3.5 10h13" />);
export const Calculator = glyph("calculator", <>
  <rect x="3.5" y="2" width="13" height="16" rx="2" />
  <path d="M6.5 5.5h7m-7 4h.1m3.4 0h.1m3.4 0h.1m-7.1 3h.1m3.4 0h.1m3.4 0v3m-7 0h.1m3.4 0h.1" />
</>);
export const MoreHorizontal = glyph("more", <g fill="currentColor" stroke="none">
  <circle cx="4" cy="10" r="1.35" /><circle cx="10" cy="10" r="1.35" /><circle cx="16" cy="10" r="1.35" />
</g>);
export const ListPlus = glyph("pool-add", <path d="M3 5h14M3 10h7M3 15h7M15 10v7m-3.5-3.5h7" />);
export const ListMinus = glyph("pool-remove", <path d="M3 5h14M3 10h7M3 15h7m2-1.5h6" />);
export const Pause = glyph("pause", <path d="M6.5 4v12M13.5 4v12" />);
export const Play = glyph("play", <path d="m6.5 3.5 10 6.5-10 6.5Z" />);
export const Power = glyph("power", <path d="M10 2v8M5 5.5a7 7 0 1 0 10 0" />);
export const Square = glyph("square", <rect x="3.5" y="3.5" width="13" height="13" rx="2" />);
export const ExternalLink = glyph("open-external", <path d="M8 3H5a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-3M10 10l7.5-7.5M12 2.5h5.5V8" />);
export const Pin = glyph("pin", <path d="m11 2 7 7m-6-6-4 4-4 .5L12.5 16l.5-4 4-4M8 12l-5.5 5.5" />);
export const List = glyph("list", <path d="M3 5h.1M3 10h.1M3 15h.1M7 5h10M7 10h10M7 15h10" />);
export const FolderOpen = glyph("folder", <path d="M2 15V5a1.5 1.5 0 0 1 1.5-1.5h4L10 6h5a1.5 1.5 0 0 1 1.5 1.5V9M2 15l2-6h14l-2 6a2 2 0 0 1-2 1.5H3.5A1.5 1.5 0 0 1 2 15Z" />);
export const Save = glyph("save", <path d="M3 3h11l3 3v11H3zM7 3v5h6V3M6.5 17v-5h7v5" />);
export const Trash = glyph("trash", <><path d="M3 5.5h14M7 5.5v-3h6v3M5 5.5l.8 12h8.4l.8-12M8.5 8.5v6M11.5 8.5v6" /></>);
export const Calendar = glyph("calendar", <>
  <rect x="2.5" y="4" width="15" height="13.5" rx="2.5" />
  <path d="M6.5 2v4M13.5 2v4M2.5 8.5h15M6.5 12h2M11.5 12h2" />
</>);
export const CalendarClock = glyph("subscription-expiry", <>
  <path d="M9 17.5H5A2.5 2.5 0 0 1 2.5 15V6.5A2.5 2.5 0 0 1 5 4h10a2.5 2.5 0 0 1 2.5 2.5V9M6.5 2v4M13.5 2v4M2.5 8.5h15" />
  <circle cx="14" cy="14" r="4" />
  <path d="M14 12v2h1.5" />
</>);
export const Search = glyph("search", <><circle cx="8.5" cy="8.5" r="5.5" /><path d="m12.5 12.5 4.5 4.5" /></>);
export const Mail = glyph("email", <>
  <rect x="2.5" y="4.5" width="15" height="11" rx="2" />
  <path d="m3 6 7 5 7-5" />
</>);
export const Copy = glyph("copy", <>
  <rect x="6.5" y="6.5" width="11" height="11" rx="2.5" />
  <path d="M3.5 13.5H3A1.5 1.5 0 0 1 1.5 12V3A1.5 1.5 0 0 1 3 1.5h9A1.5 1.5 0 0 1 13.5 3v.5" />
</>);
export const ClipboardPaste = glyph("paste", <>
  <rect x="6" y="2" width="6" height="4" rx="1.5" /><rect x="9" y="10" width="8" height="8" rx="1.5" />
  <path d="M6 4H4.5A1.5 1.5 0 0 0 3 5.5v10A1.5 1.5 0 0 0 4.5 17H6M12 4h1.5A1.5 1.5 0 0 1 15 5.5V7" />
</>);
export const Scissors = glyph("cut", <>
  <circle cx="5" cy="5" r="2.5" /><circle cx="5" cy="15" r="2.5" />
  <path d="m7 7 10 10M7 13 17 3" />
</>);
export const Download = glyph("download", <path d="M10 2.5v10m-3.5-3.5 3.5 3.5 3.5-3.5M3 13.5v3A1.5 1.5 0 0 0 4.5 18h11a1.5 1.5 0 0 0 1.5-1.5v-3" />);
export const Upload = glyph("upload", <path d="M10 12.5v-10m-3.5 3.5L10 2.5 13.5 6M3 13.5v3A1.5 1.5 0 0 0 4.5 18h11a1.5 1.5 0 0 0 1.5-1.5v-3" />);
export const CloudUpload = glyph("transfer", <path d="M5 14.5a4 4 0 0 1-.5-8A5 5 0 0 1 14 5a4.8 4.8 0 0 1 1 9.5M10 18V9m-3 3 3-3 3 3" />);
export const Loader = glyph("loading", <path d="M17 10a7 7 0 1 1-7-7" />);
export const RefreshCw = glyph("refresh", <path d="M16.5 7A7 7 0 0 0 4 5l-1.5 2m0-4v4h4M3.5 13A7 7 0 0 0 16 15l1.5-2m0 4v-4h-4" />);
const rollback = "M3 8a7 7 0 1 1 1 7M3 3.5V8h4.5";
export const RotateCcw = glyph("reset", <path d={rollback} />);
export const History = glyph("history", <path d={`${rollback}M10 6v4l2.5 1.5`} />);
export const SlidersHorizontal = glyph("filters", <>
  <path d="M2.5 5h3m4 0h8M2.5 15h8m4 0h3" />
  <rect x="5.5" y="2.5" width="4" height="5" rx="1.5" />
  <rect x="10.5" y="12.5" width="4" height="5" rx="1.5" />
</>);
export const Braces = glyph("technical", <path d="M6.5 2.5H5A1.5 1.5 0 0 0 3.5 4v3.5L1.5 10l2 2.5V16A1.5 1.5 0 0 0 5 17.5h1.5M13.5 2.5H15A1.5 1.5 0 0 1 16.5 4v3.5l2 2.5-2 2.5V16a1.5 1.5 0 0 1-1.5 1.5h-1.5" />);
export const Bell = glyph("notifications", <>
  <path d="M5 8a5 5 0 0 1 10 0v3.5l2 3h-14l2-3zM8 17.5h4M10 1.5V3" />
</>);
export const Moon = glyph("dark-theme", <path d="M16.8 12A7.5 7.5 0 0 1 8 3a7.5 7.5 0 1 0 8.8 9Z" />);
export const Sun = glyph("light-theme", <>
  <circle cx="10" cy="10" r="3.5" />
  <path d="M10 1.5V3m0 14v1.5M1.5 10H3m14 0h1.5M4 4l1 1m10 10 1 1M4 16l1-1M15 5l1-1" />
</>);

// Direction is literal; status remains distinguishable without colour.
export const ArrowUpRight = glyph("arrow-up-right", <path d="M5 15 15 5M5 5h10v10" />);
export const ArrowRight = glyph("arrow-right", <path d="M3 10h14m-6-6 6 6-6 6" />);
export const ArrowLeft = glyph("arrow-left", <path d="M17 10H3m6-6-6 6 6 6" />);
export const ArrowRightLeft = glyph("switch", <path d="M3 6h14m-3-3 3 3-3 3M17 14H3m3-3-3 3 3 3" />);
export const Maximize = glyph("expand", <path d="M11 3h6v6m0-6-5 5M9 17H3v-6m0 6 5-5" />);
export const Minimize = glyph("shrink", <path d="M17 9h-6V3m0 6 6-6M3 11h6v6m0-6-6 6" />);
export const ArrowUp = glyph("arrow-up", <path d="M10 17V3m-6 6 6-6 6 6" />);
export const ArrowDown = glyph("arrow-down", <path d="M10 3v14m-6-6 6 6 6-6" />);
export const ArrowUpDown = glyph("sort", <path d="M6 17V3M2.5 6.5 6 3l3.5 3.5M14 3v14m-3.5-3.5L14 17l3.5-3.5" />);
export const SortDescending = glyph("sort-descending", <path d="M3 5h9M3 10h6M3 15h3m9-12v14m-3.5-3.5L15 17l3.5-3.5" />);
export const ListOrdered = glyph("ordered-list", <><path d="M8 5h9M8 10h9M8 15h9M2.5 3.5H4V7M2.5 12.5c0-2 3-2 3-.2 0 1.2-3 2.1-3 4h3" /></>);
export const Sparkles = glyph("automatic", <><path d="m11 3 1.8 5.2L18 10l-5.2 1.8L11 17l-1.8-5.2L4 10l5.2-1.8Z" /><path d="M4 2v4M2 4h4" /></>);
export const GripVertical = glyph("reorder", <>{[5, 10, 15].map(y => <g key={y}><circle cx="7" cy={y} r=".8" fill="currentColor" stroke="none" /><circle cx="13" cy={y} r=".8" fill="currentColor" stroke="none" /></g>)}</>);
export const ChevronDown = glyph("chevron-down", <path d="m5 7.5 5 5 5-5" />);
export const ChevronUp = glyph("chevron-up", <path d="m5 12.5 5-5 5 5" />);
export const ChevronLeft = glyph("chevron-left", <path d="m12.5 5-5 5 5 5" />);
export const ChevronRight = glyph("chevron-right", <path d="m7.5 5 5 5-5 5" />);
export const Check = glyph("check", <path d="m3.5 10 4 4 9-9" />);
export const Minus = glyph("selection-partial", <path d="M4 10h12" />);
export const CheckCheck = glyph("read-all", <path d="m2 10 3.5 3.5L13 6M9 12l1.5 1.5L18 6" />);
export const CircleCheck = glyph("success", <><circle cx="10" cy="10" r="7.5" /><path d="m6.5 10 2.5 2.5 4.5-5" /></>);
export const CirclePause = glyph("paused", <><circle cx="10" cy="10" r="7.5" /><path d="M8 7v6m4-6v6" /></>);
export const CircleX = glyph("error", <><circle cx="10" cy="10" r="7.5" /><path d="m7.5 7.5 5 5m0-5-5 5" /></>);
export const CircleAlert = glyph("warning", <><circle cx="10" cy="10" r="7.5" /><path d="M10 5.5v5" /><circle cx="10" cy="14" r=".75" fill="currentColor" stroke="none" /></>);
export const CircleHelp = glyph("help", <><circle cx="10" cy="10" r="7.5" /><path d="M7.75 7.5a2.25 2.25 0 1 1 3.4 1.94c-.75.46-1.15.81-1.15 1.56" /><circle cx="10" cy="14" r=".75" fill="currentColor" stroke="none" /></>);
export const Clock3 = glyph("waiting", <><circle cx="10" cy="10" r="7.5" /><path d="M10 5.5V10h4" /></>);
export const Info = glyph("info", <><circle cx="10" cy="10" r="7.5" /><path d="M10 6v.1M9 9.5h1v4h1" /></>);
export const Ban = glyph("cancelled", <><circle cx="10" cy="10" r="7.5" /><path d="m5 5 10 10" /></>);
export const Bot = glyph("background", <>
  <rect x="3" y="6" width="14" height="10.5" rx="3" /><path d="M10 6V2.5H7m0 8v1.5m6-1.5v1.5M1.5 10v2m17-2v2" />
</>);
export const TriangleAlert = glyph("attention", <path d="M8.7 3.5a1.5 1.5 0 0 1 2.6 0l7 12a1.5 1.5 0 0 1-1.3 2.2H3a1.5 1.5 0 0 1-1.3-2.2zM10 8v3.5m0 3v.1" />);

// Data and timing glyphs are small structural symbols, not decorative charts.
export const Coins = glyph("credits", <>
  <ellipse cx="7.5" cy="5" rx="5" ry="2.5" />
  <path d="M2.5 5v8c0 1.4 2.2 2.5 5 2.5M2.5 9c0 1.4 2.2 2.5 5 2.5M12.5 5v2" />
  <circle cx="14" cy="14" r="4" />
</>);
export const TrendingUp = glyph("trend", <path d="m2.5 15 5-5 3.5 3.5L18 6m-5 0h5v5" />);
export const Zap = glyph("fast", <path d="M11.5 2 4 11h5.5l-1 7L16 9h-5.5z" />);
export const Rocket = glyph("ultrafast", <>
  <path d="M6 11Q9 2.5 17.5 2.5 17.5 11 9 14zM8 7H5l-3 4h4m7 1v3l-4 3v-4m-4 0-2.5 3.5L6 16" />
  <circle cx="12.5" cy="7.5" r="1.25" />
</>);
export const BrainCircuit = glyph("reasoning", <path d="M10 5a3 3 0 0 0-6 .5V7a4 4 0 0 0 0 6v1.5a3 3 0 0 0 6 .5V5ZM4 7l2 .5M4 13l2-1M10 6h4l2-2m-6 6h7m-7 4h4l2 2" />);
export const CreditCard = glyph("payment", <>
  <rect x="2.5" y="4" width="15" height="12" rx="2.5" />
  <path d="M2.5 8h15M6 12h3" />
</>);
export const Database = glyph("tokens", <>
  <ellipse cx="10" cy="4.5" rx="7" ry="2.5" />
  <path d="M3 4.5v10c0 1.4 3.1 2.5 7 2.5s7-1.1 7-2.5v-10M3 9.5c0 1.4 3.1 2.5 7 2.5s7-1.1 7-2.5" />
</>);
export const Table = glyph("table", <>
  <rect x="2.5" y="3" width="15" height="14" rx="2" /><path d="M2.5 8h15m-15 4.5h15M8 8v9" />
</>);
export const Gauge = glyph("speed", <>
  <path d="M4 16a7.5 7.5 0 1 1 12 0M10 3v2M3 10h2m10 0h2m-7 0 3-3" />
  <circle cx="10" cy="10" r="1" fill="currentColor" stroke="none" />
  <path d="M7 16h6" />
</>);
export const Cpu = glyph("processor", <><rect x="5" y="5" width="10" height="10" rx="2" /><path d="M8 2v3m4-3v3M8 15v3m4-3v3M2 8h3m-3 4h3m10-4h3m-3 4h3" /><rect x="8" y="8" width="4" height="4" rx=".5" /></>);
export const Timer = glyph("duration", <>
  <circle cx="10" cy="11" r="6.5" />
  <path d="M7.5 1.5h5M10 1.5v3M15 6l1.5-1.5M10 7.5V11l2 2" />
</>);
export const Radio = glyph("in-flight", <>
  <path d="M3.5 6.5a7.5 7.5 0 0 1 13 0M16.5 13.5a7.5 7.5 0 0 1-13 0M2.5 3.5v3h3m12 10v-3h-3" />
  <circle cx="10" cy="10" r="1.5" fill="currentColor" stroke="none" />
</>);
