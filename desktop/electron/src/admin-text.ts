// Every sentence the Admin forwarder shows a person, in one place (ADMIN_UI row A24). English source
// only: the keys are the names the translation table (row A3) will take over in one step.

export const ADMIN_TEXT = {
  "admin.refused": "This request is not one Admin mode may send.",
  "admin.notConnected": "Admin mode is not connected to the primary yet. Sign in again, then retry.",
  "admin.plainHttp": "The primary must be reached over HTTPS under its pin. Plain HTTP is refused.",
  "admin.badPin": "The primary's certificate does not match the pin this app holds. Nothing was sent.",
  "admin.unreachable": "The primary did not answer.",
  "admin.tooLarge": "The primary's answer was larger than this app accepts.",
  "admin.notJson": "The primary's answer was not readable.",
} as const;

export type AdminTextKey = keyof typeof ADMIN_TEXT;
