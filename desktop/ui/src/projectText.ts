// The New project dialog's English texts (ProjectDialog.tsx), read in the user's language: the keys
// are app.projectText.* in i18n/*.json, collected by i18n/extract.mjs like Admin's text modules.
import { localized, msg, type AdminLocale } from "./i18n";

export function projectTextFor(locale: AdminLocale) {
  const projectText = localized({
    newTitle: "New project",
    editTitle: "Edit project",
    close: "Close",
    name: "Name",
    namePlaceholder: "Website redesign",
    goal: "What do you want to work on?",
    optional: "(optional)",
    goalPlaceholder: "Speed up the search page",
    instructions: "Instructions",
    context: "Context",
    addFiles: "Add files",
    knowledge: "Knowledge files",
    drop: "Drop in files or folders, or add manually",
    cancel: "Cancel",
    create: "Create project",
    save: "Save",
    needsName: "Give the project a name.",
    remove: (name: string) => msg("Remove {name}", { name }, locale),
    taken: (name: string) => msg("You already have a project called {name}.", { name }, locale),
    files: (count: number) => msg("{count, plural, one {# file} other {# files}}", { count }, locale),
    tooLarge: (name: string, limit: number) => msg("{name} is larger than {limit} MB and was left out.", { name, limit }, locale),
    tooMany: (max: number) => msg("At most {max} files can be added at once.", { max }, locale),
    notAdded: (count: number) => msg("The project was made, but {count, plural, one {# file was} other {# files were}} not added.", { count }, locale),
  }, locale);
  return projectText;
}
