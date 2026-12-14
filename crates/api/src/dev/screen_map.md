# Screens of the app (apps/ui/src)

Every screen sits in one shell: a sidebar with the screens below, an account menu (settings,
sign out), and a "Dev panel" button for people with dev access.

- `/` and `/t/<thread>`: Ask. A chat box; answers cite documents. A document can open in a
  panel beside the chat (`?doc=<id>`, also `/ask?doc=<id>`).
- `/interview`: Interviews. A guided conversation that captures what a person knows.
- `/vault`, `/vault/<id>`: Vault (files). Upload, list, filter and open documents, pictures and
  videos; a video can open at a moment (`?t=<seconds>`).
- `/conflicts`: Conflicts. Statements that disagree, side by side, for someone to resolve.
- `/questions`: Open questions. Questions nobody has answered yet.
- `/ontology`, `/ontology?branch=<name>`: Ontology. The types of things and how they relate,
  with proposed changes on a branch for review.
- `/ledger`: Ledger. The audit trail of who changed what.
- `/memory`: Memory. What the assistant remembers for this person.
- `/settings/models`: Settings for admins: the models the workspace uses, and organisation
  settings.
- `/settings/customise`: Customise: everyone's own look and preferences (theme, language).
- `/settings/members`: Members: invite people, change roles, remove or erase someone.
- `/settings/mods`: Mods: local changes to the app's look and behaviour (when allowed).
- Sign-in pages (`/auth/...`) are served by the server, not the app's screens.
