# Duplicate skills: Disabled, a reason, one recommended action

Status: approved by the owner in conversation, 2026-12-13 ("go with the rest
of your recommendations").

## Intent

A copy of a skill that Scenery will not sync used to read "Held" with the
reason "slug collision". Nobody understands that. A user must see at a glance
that the copy is not in use, why, and what one click fixes it.

## Goals

1. **State.** A copy Scenery holds reads **Disabled** (Mac app and portal).
   The two-state rule stays: Portal, Local; Disabled is the third word, for a
   copy that is off (by the user, by the check, or held).
2. **Reason on the detail page**, in plain words, with the path of the copy.
   For a differing copy of a skill that is already synced: "Duplicate: another
   copy of this skill is already published."
3. **One recommended button: Remove duplicate.** Keeps the published copy and
   moves the other copy to backups. Restore original setup returns it. Nothing
   is deleted.
4. **Other actions in a menu next to it:**
   - **Compare**: a standard line diff of this copy against the published
     copy, per file. From the diff, the user can use this copy.
   - **Use this copy instead**: this copy's content becomes the new version of
     the skill. An own skill gets a new private version (the existing edit
     flow); a catalog skill becomes a private branch the user submits for IT
     review (the existing change-request flow). The replaced content is backed
     up first.
5. The buttons live in the **Mac app** (it has both copies on disk). The
   portal shows Disabled and the reason, and says to fix it in Scenery on that
   Mac.
6. Portal wording: a skill the runner has found and will manage on its next
   sync reads **Syncing** (was "Waiting for next scan").

## Non-goals

- Buttons for this in the portal (needs the held copy uploaded as a draft;
  second step).
- A merge tool. Compare shows; it does not edit.
- Changing free mode.

## Anti-goals

- Deleting a user's files. Every removal is a verified backup first.
- Replacing a published copy with no undo. (The one-click "keep the other
  copy" built on 2026-12-12 was removed for exactly this: it deleted the
  displaced tree without re-verifying the backup, was not crash-safe, and its
  notice could be false.)
- The app writing to client folders itself. Every change goes through the
  runner.

## Approaches considered

1. **App-first, runner does the work (chosen).** Both copies are local; the
   runner already has `sync choose` (verified backup, journal, restore).
2. **Portal-first.** Needs the held copy uploaded, a server diff and a
   directive back to the Mac. More moving parts, and it uploads content the
   user has not chosen to share.
3. **Auto-resolve (newest wins).** Rejected earlier: the runner never picks.

## Design

**Runner.**
- `sync compare --json <held item id>`: read-only. For the held copy and the
  synced copy of the same skill: per file `same | changed | only_here |
  only_published`; for text files under a size cap, both contents; otherwise
  hash and size. Paths masked as `~`.
- `sync choose --use <held item id> --json`: makes the held copy the skill's
  content. Order: verified backup of the synced copy's tree (takeover record,
  journal reason `sync_use`), journal entry written and synced BEFORE the
  swap, content replaced, held path relinked to the synced copy, hold
  forgotten. A crash at any point leaves either the old state or a state the
  next start completes or rolls back from the journal. Restore original setup
  returns both original trees. Limited to the same folders as `sync choose`.
  The normal edit detection then uploads the change (own: new private
  version; catalog: branch).
- `sync choose --keep <synced copy>` stays as it is; it is "Remove duplicate".

**App.**
- Chip "Disabled" (gray, no mark needed beyond the existing attention mark)
  for held copies; reason line and path on the detail page.
- Detail page: primary button "Remove duplicate"; a menu button beside it
  with "Compare" and "Use this copy instead". The list row's action is the
  same primary button.
- Compare sheet: file list with status, unified line diff for text files
  (Swift's `CollectionDifference`; no dependency), "Use this copy" and
  "Remove duplicate" at the bottom. For a catalog skill, after "Use this
  copy", the sheet says the change is a private branch and links to the
  portal page where it is submitted for review.
- A plain pair (two differing copies, neither synced yet) keeps "Choose a
  copy", now titled by the same rules; Compare works there too (copy vs copy).

**Portal.** Held row: chip "Disabled", reason text, "Fix this in Scenery on
<device name>". Waiting chip reads "Syncing".

## Calls made here

- "Remove duplicate" instead of "Delete": it is a backup, and the word should
  not promise a deletion we never do.
- "Use this copy instead" for an own skill needs no IT review (it is the
  user's private skill; sharing is separate). Review applies to catalog
  skills, through change requests.

## Left to the builder

- Size cap and binary detection for compare.
- Exact wording of other hold reasons (secret found, contains a link, …);
  same pattern: Disabled + reason + one fix.
- Whether `--use` shares the swap code with `own_toggle`'s park/unpark.
