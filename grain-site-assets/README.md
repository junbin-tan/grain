# Grain: website assets

Everything here comes from the real Grain interface (the current `main` build), rendered with Playwright on demo data.
The meetings, names and numbers are made up. 2560×1600 (@2x of a 1280×800 window).

## Folders

- `screenshots/raw/`: the app window alone, edge to edge. Use these when your site draws its own device frame.
- `screenshots/framed/`: the same screens in a macOS window (traffic lights, 12 px corners, soft shadow) on the `paper-sunken` ground, 2880×1920. Drop them straight into a page.
- `social/og-image-1200x630.png`: link preview for Open Graph and Twitter cards (served at 2400×1260 for retina).
- `brand/`: logo files copied unchanged from `design/assets`. Don't redraw or retype them.

## Suggested page order and captions

| # | File | Use for | Caption |
|---|---|---|---|
| 1 | 01-enhanced-notes | **Hero** | Your notes and the transcript, written up on your Mac. Every point links to the moment it was said. |
| 2 | 03-live-recording | How it works, step 1 | Record any call or in-person meeting. No bot joins. Me and Them are kept apart. |
| 3 | 05-my-notes → 01-enhanced-notes | Before / after pair | Jot short phrases. Grain fills in the rest from the transcript and never overwrites your notes. |
| 4 | 06-transcript-cited | "Every claim has a source" | Click a citation and land on the exact line, with marked moments along the way. |
| 5 | 07-ask-this-meeting | Ask, per meeting | Ask about a meeting. Answers cite the transcript, numbered and clickable. |
| 6 | 08-ask-grain | Ask, across meetings | Ask across every meeting. A local model answers using only your meetings. |
| 7 | 12-action-items | Feature grid | Action items with owners and deadlines, each linked back to where it was agreed. |
| 8 | 11-search | Feature grid | Search titles, notes, transcripts and action items, on device. ⌘K from anywhere. |
| 9 | 15-settings-privacy | Privacy section | Your data stays in one folder on your Mac. Delete audio, or everything, any time. |
| 10 | 13-models | Privacy / tech section | Pick the speech model that suits your languages. Everything runs locally. |
| 11 | 14-export | Feature grid | Export to Markdown, PDF and more. Plain files you own. |
| 12 | 09-meetings | Library | All your meetings in one place, stored on this Mac. |
| 13 | 16/17-onboarding | "Set up in a minute" | Set up in a minute: no account, no sign-in. |

Dark versions (02, 04, 10): use with `prefers-color-scheme: dark`, or as one dark band partway down the page.

## Logo on the site

- **Header:** `grain-lockup.svg` on light grounds, `grain-lockup-reverse.svg` on dark. At least 72 px wide; keep about one x-height clear on every side.
- **Favicon:** `grain-app-icon-32.png` and `-16.png` (or `grain-mark.svg` for an SVG favicon). Apple touch icon: `grain-app-icon-256.png` (or the 512).
- **Download button / App Store-style badge:** `grain-app-icon-128.png` next to "Download for Mac".
- **Footer, or anywhere the mark already appears:** `grain-wordmark.svg`.
- **Don't** recolour bars, move the highlighted bar, set the mark upright, add gradients or glows, put the bare mark on `malt` or busy photos, or write "Grain" with a capital G *in the logo*. In body text it's "Grain".
- `grain-logo-sheet.png` shows every variant together for reference.

## Site styling that matches the app

- Ground `#F6F1E7` (paper), text `#1E1A15` (ink), secondary `#5C5348`. One accent only: malt `#C8862E`, for the primary button or a citation-style highlight. No blues or gradients.
- Headings in Newsreader, UI and body in Inter, timestamps and small proof points ("Transcribed on this Mac") in JetBrains Mono. Self-host the fonts.
- Voice: sentence case, no exclamation marks, no "powered by AI". Say where things happen: "on your Mac", "no bot joins".
- Recording-consent note for the record section: "Tell everyone you're recording. Consent rules vary by place."

## Regenerating

`scripts/site-shots/` in the repo (`demo.js` holds the demo data, `shoot.mjs` captures and frames the screens). Run `npx vite --port 5179`, then:
`PW=<path to playwright>/index.mjs URL=http://localhost:5179 node scripts/site-shots/shoot.mjs out/`
