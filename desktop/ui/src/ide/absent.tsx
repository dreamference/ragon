// What the editor's panel does not carry (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.3): Admin, Settings,
// Customize, Explore, Scheduled, the welcome dialog, the pet, Quick Entry, terminals, drawn diagrams, the PDF reader
// and every direct request. `vite.ide.config.ts` puts this module in the place
// of the ones that have them, so their code, and the addresses in it, never reach the extension's package.
// The page talks to the extension host alone.
import type { ReactNode } from "react";

const refuse = (what: string) => new Error(`${what} is not in the editor. Open this chat in the Ragon app.`);

/** Stands in for the global `fetch`: the page's policy has no `connect-src`, so a request could only fail. */
export const fetch = (): Promise<never> => Promise.reject(refuse("This"));

// ./admin/transport, ./admin/production, ./admin/ask/connect, ./admin/AdminShell
export const canAdmin = (_session: unknown): boolean => false;
export const adminOnlyInBrowser = (_host: string, _session: unknown): boolean => false;
export const webSession = (): Promise<null> => Promise.resolve(null);
export const webWindowOwner = (_session: unknown): Promise<null> => Promise.resolve(null);
export const webBrowserOnly = (): Promise<null> => Promise.resolve(null);
export const mockPrimary = (): null => null;
export const webAdminMessage = (): Promise<never> => Promise.reject(refuse("Admin"));
export const connectAdmin = (): Promise<never> => Promise.reject(refuse("Admin"));
export const connectAsk = (): undefined => undefined;
// The rest of ./admin/transport, which only the Admin pages read: absent.test.ts holds this list to that module's
// exports, so that a name App.tsx takes from it next is here before the panel is packed.
export const isAskActing = (_message: unknown): boolean => false;
export const isAskReview = (_answer: unknown): boolean => false;
export const needsStepUp = (_answer: unknown): boolean => false;
export const typedNodeName = (_action: string, _inputs: unknown): boolean => false;
export const accountToken = (): Promise<null> => Promise.resolve(null);
export const storedAccountRole = (): null => null;
export const primaryNow = (_transport: unknown): string => "";
export const madeForPrimary = <T,>(transport: T): T => transport;
export const previewActions = (): never[] => [];
export const inputRisk = (): never => { throw refuse("Admin"); };
export class AskAdvisorError extends Error {}
export class AskModeUnknownError extends Error {}
export class AdminAnswerError extends Error {}
export class AdminRunOutcomeUnknown extends Error {}
export class InsecureOriginError extends Error {}
export const AdminShell = (): ReactNode => null;
export const AdminConnecting = (): ReactNode => null;
export const ModeSwitch = (): ReactNode => null;

// The pages App.tsx does not open in the editor (`useAppPage`), and what it reads from their modules
export const TerminalView = (): ReactNode => null;
export const SettingsDialog = (): ReactNode => null;
export const settingsNavigation = (): never[] => [];
export const settingsPageOf = (): null => null;
export const humanBytes = (n: number): string => `${Math.round(n / 1024)} KB`;
export const ExtensionsView = (): ReactNode => null;
export const ExploreView = (): ReactNode => null;
export const ScheduledView = (): ReactNode => null;
export const WelcomeDialog = (): ReactNode => null;
export const showsWelcome = (): boolean => false;
export const PetView = (): ReactNode => null;
export const QuickView = (): ReactNode => null;
export const DOCS_URL = "";

// pdfjs-dist
export const GlobalWorkerOptions = { workerSrc: "" };
export const getDocument = (): { promise: Promise<never> } => ({ promise: Promise.reject(refuse("The PDF reader")) });

// mermaid (a drawing brings its own <style>, which the policy refuses: the source stays as a code block)
export default {
  initialize(): void {},
  render: (): Promise<never> => Promise.reject(refuse("Diagram drawing")),
};
