export type Page =
  | "Activity"
  | "Focus"
  | "Projects"
  | "Shelf"
  | "Codex"
  | "Fill"
  | "Music"
  | "Settings";
export const pageInfo: Record<Page, { title: string }> = {
  Activity: { title: "Overview" },
  Focus: { title: "Focus" },
  Projects: { title: "Projects" },
  Shelf: { title: "Shelf" },
  Codex: { title: "Codex" },
  Fill: { title: "Screen helper" },
  Music: { title: "Music" },
  Settings: { title: "Settings" },
};
