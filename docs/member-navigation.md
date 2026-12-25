# Navigate from source and class members

Source and member navigation uses only the current cached snapshot. It never executes repository code, fetches external library source, or guesses targets by global bare-name matching.

## Source pane

- Right-click any source line or choose **Navigate line N** to open its menu.
- With the source pane focused, use `Up`/`Down` or `Home`/`End` to pick a line and `Shift+F10` to open its menu (normal text selection and copy remain unchanged).
- Indexed callable declarations show an inline **Sequence** action on hover or keyboard focus. Inline action metadata loads at the source pane's full index pin in pages of 200 declarations (**More source actions** loads additional pages; line menus work independently).
- Line menus list measured declarations on that line and the nearest enclosing method or class: **Sequence**, **Class diagram** (for supported types), **Inspect**, or **Read declaration source**. Call graph is listed as not available yet.
- **Browser history and deep links:** Back returns to the previous source position and selection in the current session; Forward reopens the diagram. Sequence URLs use `#sequence?sid=…` (generated links include checkout key and full index pin). Logout, a checkout switch, or a new index pin ends the old source positions. A malformed link, or one for another checkout, is refused with a message; a stale deep link or Back/Forward entry clears the URL without adding a history entry and opens **Architecture** with no error (#951).

**What source navigation does and does not resolve:**

- Navigation is **line-based**, not compiler go-to-definition for an arbitrary token under the cursor.
- For resolved-callee actions, the browser uses the sole published semantic producer covering that language at the snapshot (`semanticProducerPolicy: "solePublished"`, #483). With no producer, only syntax choices appear; with multiple producers for one language, the menu reports `multiple semantic producers for <language>; showing syntax`.
- Menus label measured declarations as **syntax** and eligible callees as **resolved**. Unresolved, stale, external, and dispatch-only bindings never become callee actions. A type hint, a same-class name or a participant label is not a resolved callee either.
- **External library source and live Git diffs** have no workspace Sequence or Class diagram actions.

## Class members

- Clicking a method name in **Classes** opens its sequence directly.
- Click a field, or right-click any member, to inspect navigation choices. Method menus can offer both the method's sequence and its declared parameter/return type hints. The fallback cards also have a separate type-hint link and a menu button on each row. Primitive, unmatched, or unsupported types do not create invented targets.
- Java field names and types are paired via a bounded cached Java syntax tree and recorded type evidence, never neighboring text guesses.

## API and bounds

- `POST /api/navigation` (loopback, bearer auth, Host/Origin checks) accepts either:
  - `{expectedRevision, path, line, semanticProducerId?, semanticProducerPolicy?}`
  - `{expectedRevision, classId, memberName, startByte, endByte}` (must match a stored member exactly)
- Without `semanticProducerId` or `semanticProducerPolicy`, the API stays syntax-only.
- Responses are capped at **512 KiB** (`MAX_RESPONSE_BYTES`) and return measured symbols with action, reason, certainty, warnings, and partial/limit status. Type links remain syntax candidates, not compiler-resolved types.

See the [Source and member navigation contract](member-navigation-contract.md) for exact request/response schemas.
