# Edit pages in the portal

Use the editor for a page the team maintains in Lekton. For a page imported from Git, change the repository and sync it. For a page created from a PDF, return to the upload form.

## Create and check a page

With `features.editor` enabled, sign in as a Super Admin or global Content Manager. Open **Create Page** from the account menu, choose a title and an access level you can read, and add a short paragraph. Save and reopen the page as a member of its audience.

A source-specific grant cannot edit a hand-authored page. A Content Manager must also be able to read a draft to edit it. Only a Super Admin can change an existing page’s access level.

## Preserve formatting

The visual editor supports Markdown shortcuts and image uploads. A page that would lose structure on a round trip, such as a complex table or diagram, opens as Markdown source. Editing the body visually stores HTML. Saving only metadata preserves the existing format.

Changing the body saves a prior revision. If saving the revision fails, the edit stops. Keep your text, check the storage error with an operator and retry. Archiving hand-authored pages is currently unavailable.

## Customize the portal home

Use `/edit/home` for a hand-authored introduction. To own the page in Git instead, sync `slug: home` with `lekton-import: true` from a source without a prefix. A scoped publishing token needs the exact `home` scope.

Readers without access see the standard welcome. A link you write into the introduction remains visible even if its target is restricted. Check it as a second reader before publishing. See [Theming](../theming.md) to change the portal’s appearance.

## Upload a PDF

Enable `features.document_upload` for the separate guided form. A Super Admin or global Content Manager can create a page linked to a PDF. An AI-generated summary also requires RAG. Review the proposed summary before saving and verify the link as a reader. Upload-form documents can be archived by authorized users.
