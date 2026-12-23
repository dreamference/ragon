import type { AdminLocale } from ".";
import { desktopMessages, type DesktopMessage } from "./desktopMessages";

/** The words for a keymap action (keymap.json), by its id; the numbered ones share a text with `{n}`. */
export const COMMAND_TEXT: Record<string, DesktopMessage> = {
  newWindow: "newWindow", settings: "openSettings", shortcuts: "showShortcuts", openFolder: "openFolder", back: "back", forward: "forward",
  fontBigger: "fontBigger", fontSmaller: "fontSmaller", fontReset: "fontReset", toggleSidebar: "toggleSidebar", bottomPanel: "toggleBottomPanel",
  clearUnread: "clearUnread", undoAction: "undoAction", redoAction: "redoAction", closeTab: "closeTab", reopenTab: "reopenTab",
  closeOtherTabs: "closeOtherTabs", fullScreen: "toggleFullScreen", quit: "quit", newChat: "newChat", temporaryChat: "newTemporaryChat",
  copyLastCodeBlock: "copyLastCodeBlock", standaloneChat: "standaloneChat", quickChat: "quickQuestion", archiveChat: "archiveChat",
  markUnread: "markUnread", pinChat: "togglePin", renameChat: "renameChat", sideChat: "sideChat", searchChats: "searchChats",
  findInChat: "findInChat", findNext: "findNext", findPrevious: "findPrevious", previousChat: "previousChat", nextChat: "nextChat",
  nextAttention: "nextAttention", recentChat: "recentChatNumber", goToChat: "goToChatNumber", modelPicker: "selectEffort",
  recentModels: "recentModels", projectPicker: "projectPicker", viewAsk: "viewAsk", viewWork: "viewWork", togglePet: "togglePet",
  activityView: "toggleActivity", searchFiles: "searchFiles", fileTree: "toggleFileTree", reviewTab: "openReview", chatTabsToggle: "chatTabsToggle",
  cycleLayout: "cycleLayout", toggleBrowser: "toggleBrowser", focusMainChat: "focusMainChat", focusTab: "focusTabNumber", fullView: "toggleFullView",
  previewOpen: "openBrowserTab", copyConversationPath: "copyConversationPath", copyDeepLink: "copyDeepLink", copyWorkingDirectory: "copyWorkingDirectory",
};

const GROUP_TEXT: Record<string, DesktopMessage> = { General: "groupGeneral", Chats: "chats", Input: "groupInput", Workspace: "groupWorkspace" };

/** A command's name and group in the command menu. English keeps the keymap's own words. */
export function commandText(action: { id: string; label: string; group: string }, locale: AdminLocale | null): { label: string; group: string } {
  if (!locale || locale === "en") return { label: action.label, group: action.group };
  const [, name, number] = /^(.*?)(\d*)$/.exec(action.id) ?? ["", action.id, ""];
  const label = COMMAND_TEXT[name];
  const group = GROUP_TEXT[action.group];
  return {
    label: label ? desktopMessages[locale][label].replace("{n}", number) : action.label,
    group: group ? desktopMessages[locale][group] : action.group,
  };
}
