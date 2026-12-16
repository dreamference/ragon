import "../../../ragon-rs/web/static/design.css";
import "./fonts.css";
import "./styles.css";
import { adminLanguageReady } from "./i18n/start";

// The Admin language first. A static import of the app would not wait for it: under native ES modules a
// sibling import evaluates while another one is still awaiting, so a text module could capture English
// before the table is in. The app is imported only once the language is set.
void adminLanguageReady.then(() => import("./boot"));
