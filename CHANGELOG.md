# Atomic Voice — Changelog

## v0.4.0 — Headphone Sound & Your Mic Without a Cable
- BETA: the HEADPHONES page with its effects, 3D SOUND, and using your mic without a cable are new and marked BETA in the app. They have been tried on only a few devices, so please tell us how they work on yours. All three are off until you turn them on.
- New HEADPHONES page (BETA): change how everything your PC plays sounds on your headphones, such as games, music, films and calls. It has an equaliser with five bands you drag in a picture, extra bass, and levelling that lifts quiet sounds and holds loud ones back. The effects stay on while Atomic Voice is closed. HEAR WITHOUT EFFECTS plays the plain sound, to compare.
- HEADPHONES: 3D SOUND (BETA). Games and films in 5.1 or 7.1 sound as if they are around you, also from behind. It is off until you turn it on, and there are footsteps that walk around you to try it out.
- 3D SOUND finds its own way to your headphones. Where the driver has effects of its own, as with many headphone jacks, it plays right on the device with almost no delay, once the effects are on. In Windows, set Spatial sound to Off for those headphones, switch 3D on before you start the game, and record the game with Application Audio Capture in OBS while 3D is on. On other headphones it works through VB-CABLE: let the game play on CABLE Input, and Atomic Voice plays it on your headphones. That adds about 75 ms, which is fine for films, but you may notice it in fast games.
- 3D SOUND through VB-CABLE does not start while another app uses the cable, or while your voice goes to other apps through it, so nobody hears your game. The page then says why.
- HEADPHONES: correction for your model. Pick your headphones from a list of more than 6,000 measured ones, and choose how strong it is. The measurements come from OPRA, an open directory kept by its community (CC BY-SA 4.0).
- Headphones: HEAR WITHOUT EFFECTS now plays about as loud as your effects, so you can compare them fairly.
- CHAIN, noise removal: the choices are now one list that shows how clean the voice stays, the delay and the load of each noise remover. Click VOICE, DELAY or LOAD to put the best one first.
- The noise removers go by their own names. Light is RNNoise, Fast is DeepFilterNet3 Low Latency, Best is DeepFilterNet3, RTX is NVIDIA Noise Removal, RTX+echo is NVIDIA Noise + Echo and De-echo is NVIDIA Echo Removal. Only the names are new: your settings and presets stay as they are.
- The delay shown for the NVIDIA ones is now the real one: about 80 ms, not 10. Your voice comes out no later than before. In recordings with NVIDIA noise removal, the raw and the finished take now line up; the finished one used to be 60 ms late.
- HEADPHONES: pick which headphones or speakers the page works on. Your monitor in CHAIN stays as it is.
- Use your mic without a virtual cable (BETA): Atomic Voice can put a small plugin on your mic, so Discord, OBS and games keep using that mic and hear your finished voice. Set it up from the list of what your apps hear, or from the setup guide. While Atomic Voice is off, your apps hear your plain mic. Some apps may skip the plugin and hear your plain mic all the time: use a virtual cable with those.
- CABLE / NO CABLE, a switch in the bottom bar and in Settings > Audio: it shows how your voice gets to your apps, through a virtual cable or on your mic itself, and changes between them with one click. After a change it names the microphone to choose in Discord, OBS and games. While the sound changes over the switch waits, so extra clicks can't get in the way.
- The mic plugin and the headphone effects are new and do not work with every device. If one doesn't work with yours, everything is put back. Setting up, moving, repairing or removing one needs a Windows permission, and all sound on the PC stops for a few seconds. Uninstalling Atomic Voice also takes both off, with one Windows permission for the two.
- Uninstalling now has a window of its own, in the look of the app, light or dark as you chose in the app, or else as Windows is. It lists what goes, says before Windows asks for permission and why, and can also delete your settings, presets and downloads if you tick that. Your settings then go to the Recycle Bin. Recordings are never deleted.
- Run the installer again while Atomic Voice is installed, and it asks: repair, or uninstall. Both also work when files of the app are missing or were changed.
- When Windows asks for permission for the mic plugin or the headphone effects, it now names Atomic Voice.
- HEADPHONES: if the headphones you picked are not connected, the page says so.
- The bottom bar stays still: STOP AUDIO, the line beside it and the CABLE / NO CABLE boxes keep their places whatever the line says.
- AUTO EQ, new, in the equaliser and in the preset menu: read six lines from the screen, and the app hears what your mic does to your voice and makes the EQ that takes it out again. The next line comes by itself. It tells your mic apart from your voice, so you still sound like you. Listen to before and after at the same loudness, pick Natural, Clear or Warm, set the strength, then use it. Every point can be moved by hand afterwards, and OLD EQ brings back the one you had.
- VOICE CHECK sets its EQ in the same way.
- CHAIN, Boxes: hold the right mouse button and drag to move around, from anywhere, also from on top of a box. A right-click without moving opens the menu as before.
- CHAIN: the LIMITER has an on/off switch like the other effects. It is on until you switch it off. With it off, your loudest peaks can reach 0 dB, and the app still keeps them from going over.
- Small animations: tabs, buttons, menus and effects glide to their places. Settings > Appearance > Animations switches them off or changes their speed.
- The + beside the page tabs lists only the pages that are not open yet, and the volume bar always shows its value.
- Unplugging or changing a sound device while the app is in the tray no longer leaves you silent until you open the window. A device that another app holds is tried again until it is free.
- Sound that could not start, for example because Windows restarted its sound, is tried again by itself.
- An audio interface that changes its sample rate while in use is opened again at the right one.
- A volume boost after the limiter turns the voice down a little instead of cutting off its peaks.
- Books read better: line breaks in web pages, special characters, tables and footnotes, RTF files from Word, and text files with wrapped lines. Your takes stay on their sentences.
- A take never replaces a file that is already there, and a drive that wakes up slowly no longer hides a take.
- An export or ACX master that fails or is stopped leaves no half-finished file, and an earlier file stays until the new one is complete.
- PDF books: the PDF add-on has a newer PDF engine with security fixes. If you use it, download it once more in the Audiobook tab.
- Damaged files do less harm: settings cut off by a power cut come back from a copy, wrong values are repaired, and damaged sound files, saved edits and take lists are left out instead of causing trouble.

## v0.3.0 — A New Look for Your Voice
- Leaving the app open for days takes far less memory. With an NVIDIA graphics card it could reach gigabytes after a day or more. The settings file is also no longer written again every 30 seconds when nothing changed.
- Fewer short dropouts in the virtual mic: the small safety cushion the app adds after one now stays as long as it is needed, not just a few minutes.
- Easier on the eyes: the live waves and level graphs now glide. They used to jump across the screen in uneven steps, up to 10 pixels at a time. They now follow a steady clock and are drawn at every refresh of your screen, at any refresh rate and display scaling, also while you work in another window. They also travel at half the old speed: Settings > Appearance > Wave speed makes them slower or faster. The play line in Booth and Edit moves the same way.
- Prefer no movement? Settings > Appearance > Wave movement > Steady keeps the waves in place while a line draws the new sound over the old. This is also used when Windows is set to show fewer animations.
- When your mic or the noise removal is late for a moment, the app carries your voice on for those few milliseconds. Before, that was a short hole in the word.
- Much better gain for quiet mics: noise removal now always hears your voice at the level it works best at, however quiet or loud your mic is. Before, it could erase a very quiet voice and damage a very loud one. How loud you sound stays the same.
- Mic gain goes up to +40 dB (was +24), and voice effects no longer clip a loud voice.
- The take list follows your save folder: delete or move a recording there and it leaves the list within a second or two. Put it back and it returns.
- The + beside the page tabs lists every tool, with a line on what each one does, and takes you to it.
- VOICE CHECK, in the preset menu: read a few lines, and the app works out the input gain, low cut, gate, EQ, de-esser, compressor and loudness for your voice, your mic and your room. Listen to yourself before and after, then choose. It is saved as the preset MY VOICE, and one click takes you back.
- AUDIOBOOK: CHECK SCRIPT listens to a take and lists every word that was missed, added, read differently or said twice, and long pauses. Click a line to hear that place, or open it in EDIT. READ IT AGAIN takes you to that sentence, counts down, records it and brings you back to the list. With Follow on, it stops by itself when you have read it. It runs on your PC with a speech model from Settings.
- EDIT: CLEAN UP finds long pauses, breaths and mouth clicks in a recording. It shows how many there are before it changes anything. Pauses get as short as you say, breaths get softer, and clicks are repaired from the sound around them. Use it on the whole file or on a selection. One undo brings everything back.
- AUDIOBOOK: WORD NOTES. Write down once how to say a name or a hard word, and the note stands above it on the page, in every book. The app lists the names in your book, and one click plays how you said a name before.
- AUDIOBOOK and EDIT: save the MP3 that ACX asks for, with its loudness and peaks, room tone at both ends and 192 kbit/s.
- AUDIOBOOK: SAVE THE BOOK makes every chapter into its own MP3 for ACX, from the take you kept for each sentence. Takes are joined in the pauses, a take that is much softer or louder than the rest is evened out, the files get names ACX accepts, and a sample of up to five minutes comes with them. It shows how long each chapter is, how much is left at your own pace, and which sentences are missing, and takes you there. CHECK listens to a finished chapter and lists every word that is not as written.
- EDIT has USE CHAIN: it runs a finished recording through your effects as they are set now and saves the result as a new file. For a take made with the wrong settings, or a file from somewhere else.
- Presets for apps, in Settings > Audio: pick a preset for calls, one for streaming, and so on. It comes on when you go to that app, and your own sound comes back when you quit it. Never in the middle of a take.
- The muted marker turns white and says YOU ARE MUTED when you talk while muted. You can switch this off in Settings > Mute.
- Hold to talk, in Settings > Mute: your mic stays muted and opens only while you hold your mute shortcut. It closes a moment after you let go, so your last word is not cut off. The muted marker does not flash then, unless you talk while muted.
- A take keeps its exact length when the disk is slow for a moment: what could not be saved becomes silence, so your voice stays in time with video.
- Switching noise removal no longer interrupts your voice. The new one loads in the background and fades in.
- Noise removal "Fast" needs a little over half the processor time it did, and "Best" about a fifth less, with the same sound and delay.
- Scripts: "Mr. Smith", initials and "Stop!" he said. stay in one sentence. Headings in Markdown files become chapters, and a sentence that begins with "Part of" is no longer taken for one. Your takes stay on their sentences.
- New CHAIN page. You see your real voice travel through every effect, with its level after each one. Orange is your voice, teal is noise and what an effect takes away. Click an effect to change it below, with a live picture you can drag: frequencies with a dB scale for noise removal and EQ, levels over time for the compressor, gate, de-esser, limiter and leveler.
- CHAIN: switch between Voice and Boxes. Boxes is a blueprint space: a grid that moves and zooms with the boxes, IN and OUT pins, arrows on the wires, and the settings of the box you click in a panel on the right that you can hide. Your layout and all the wiring stay as they are. Drag an effect in Voice, or use the arrows, to change the order.
- New top bar, and a bar at the bottom of every page with mute, in and out levels, start and stop, the delay, and HEAR MYSELF with its volume.
- Pasted or duplicated boxes land in a free spot next to the originals, not on top of them. A cut box goes back where it was. In Voice, pasting puts the effect into the chain.
- Settings > Appearance > Voice pictures: Studio, or Dots for the print look.
- Clearer sound in calls and recordings of the virtual mic: the step that keeps two devices in time no longer dulls the treble (it lost up to 3 dB at 16 kHz, and the amount kept changing). The headphone monitor gets the same fix, and skipping ahead after a hiccup no longer clicks.
- The compressor no longer adds a slight roughness to low voices. Your settings sound as loud as before.
- Safer takes: a recording is saved every second, so if the app crashes you lose at most about the last second. If the disk fills up or the drive is unplugged, recording stops at once and tells you.
- ACX MP3s no longer have dead silent pauses. Strong noise removal can leave nothing at all between the words, and narrators report files turned down for that. Such a file now gets a room tone too faint to hear.
- The setup guide says to turn off noise removal in Discord and other apps: two at once can make a voice sound robotic.
- Very long recordings are safe: a WAV file can hold about 8 hours (6 in 32-bit). Before that the app ends the take and goes straight on in the next one. Until now such a file seemed to be only minutes long.
- Loading your own preset now also brings back the high cut and the gate's range, hold and release.
- A take that ends at the bottom of a page no longer counts as a take of the first sentence on the next page, which could replace a good one with silence.
- Takes on a drive that is not plugged in are kept in the book instead of being forgotten.
- Quitting from the tray now waits until a running take and your settings are saved (it used to cut off after 0.6 seconds).
- EDIT: cuts no longer click in exported files.
- Playback stops with a message when the headphones are unplugged, instead of staying on "playing".
- Follow no longer gets stuck at a lone dash, recognizes accented words, and gets cleaner audio to listen to.
- Older Windows text and RTF books keep their curly quotes and dashes. Text files open again when the PDF add-on is installed. Damaged books show an error instead of closing the app.
- Muting always fades, also in bypass, and silences echo and reverb tails. The high cut now also applies to the direct monitor.
- A failed audio start no longer leaves work running in the background, and the log starts again the day after it was full.
- CHAIN: the starting layout no longer has boxes on top of each other, and auto-align puts STUDIO REC under OUTPUT, so its cable no longer loops. If you never moved the boxes you get the new layout too; one you arranged yourself stays as it is.
- Pitch Correction and the voice effects that change pitch no longer sound metallic: the voice is moved without the ringing the old method added.
- CTRL+C, CTRL+X and CTRL+V now work, for boxes in CHAIN and for audio in EDIT. New and pasted boxes land where you click, and cutting a wire from the menu can be undone.
- Holding a key down no longer switches things over and over (SPACE used to start and stop recording in bursts). Choosing a mute shortcut no longer also triggers what that key does in the app.
- ESC stops a DROP-IN countdown first and leaves full screen last.
- AUDIOBOOK: pressing play on another take of the same sentence switches to it at once, so you can compare takes. MAKE ACX MASTER now says so if it fails.
- EDIT: SHIFT + wheel scrolls, a selection starts exactly where you pressed, and copied audio can no longer end up in a different file.
- EQ: SOLO stays on its band when you delete another one, and the readout under the mouse includes the high cut.
- BOOTH: your lyrics are kept when you close the app.
- Scanned books: a page that could not be read is tried again next time instead of staying empty.
- Closing with the window's X now rests the app fully in the tray, and update checks go on after a failed one.

## v0.2.32 — Steadier Mic & Hearing Safety
- Your voice no longer goes silent until you restart audio: a glitch from the mic is turned into a moment of silence, and noise removal and effects rebuild themselves if one goes wrong (each time is written to the troubleshooting log). STANDARD mode now ignores the leftover audio Windows marks as silence.
- AI Voice is paused in public builds while its legal requirements are reviewed.
- RTX noise removal now asks once before adding its NVIDIA driver setting (keeps the GPU at full speed to stop dropouts). You can change the answer in Settings > Audio.
- Hearing safety: the headphone monitor never plays louder than -1 dBFS, and the setup guide reminds you to start with low headphone volume.
- New Licences row in Settings > General opens the licence and credit files, which now list every library built into the app.
- The setup guide credits VB-CABLE (www.vb-cable.com), and uninstalling also removes the Start with Windows entry.

## v0.2.31 — Updates That Just Work
- Updates are signed: the app only installs an update that carries Atomic Voice's own signature, so a fake or swapped file is refused.
- If a network blocks or tampers with the main update address, the app quietly uses a second address. Security certificate checks stay fully on.
- Slow internet no longer makes an update fail after 3 minutes; it only gives up if the download stops completely. A download that is cut short is caught and tried again.
- Update errors are explained in plain words, with what to try next and an OPEN WEBSITE button. A certificate error also checks whether the PC's clock is wrong.
- If an update does not finish installing, the app tells you on its next start instead of quietly staying on the old version.
- Shows the download percentage, and checks for updates every 6 hours while the app sits in the tray.

## v0.2.30 — Mic Comes Back On Its Own & Built-in Voice Effects
- 8 new built-in voice effects for the chain (right-click the canvas, second column): Auto Leveler, Plosive Tamer, Breath Reducer, Click Remover, Dynamic EQ, Warmth, Reverb & Echo and Pitch Correction. Each has its own panel with a live readout and presets you can save.
- A mic that drops out comes back on its own, usually in under a second: unplugged and replugged, reset by Windows, taken by another app, or silent after the PC wakes from sleep. Only the mic is reopened, so noise removal, the virtual mic and a take that is recording keep going. The top bar shows MIC LOST · RECONNECTING meanwhile, and MIC MUTED IN WINDOWS when Windows itself has the mic muted.
- If the app starts with Windows before a USB mic is ready, it keeps trying and starts as soon as the mic appears, instead of staying off until you press START.
- A mic that Windows renames after it is plugged into another USB port ("2- Yeti ...") is still found.
- If noise removal falls so far behind that the mic goes nearly silent, audio restarts by itself; if it happens again, a lighter noise removal is picked so your mic keeps working.
- Windows 11 no longer puts the app into "efficiency mode" while it sits in the tray or behind a game, which slowed noise removal and the window.
- Hiding the window no longer pages the running audio engine out of memory, so the window is quick again when you open it from the tray.
- Every mic loss, reconnect and device change is written to the troubleshooting log.
- EXCLUSIVE mic mode: when Windows has exclusive control switched off for your mic, the Input panel says so in plain words and has a button that opens Windows' Recording devices, with the steps to switch it on. Windows error numbers for a busy mic are explained too.

## v0.2.29 — New Settings Page, App Size & Troubleshooting Log
- Troubleshooting log on your PC, never uploaded: opt out in the setup guide; turn it on or off, open or delete it, and see the full list of what's collected in Settings. Privacy policy updated.
- A cleaner Settings page: sections listed down the left (General, Appearance, Audio, Mute & Indicator, Workspaces, Speech models, Add-ons, Troubleshooting), one shown at a time, in boxes with more room around the text. Your version and update status stay at the bottom of the list.
- New APP SIZE setting (Settings > Appearance): make the whole app 75% to 150% of normal, on top of Windows display scaling. Ctrl + and Ctrl - also change it, Ctrl 0 resets, and your choice is remembered.
- The setup guide starts with picking a comfortable size.
- With two or more workspace tabs open in a smaller window, the tabs no longer slide under the level meter: the meter hides until there is room.
- The mouse wheel moves sliders and EQ widths a natural amount: one notch is 1% of the range (Shift for finer). Before, one notch could jump a slider a long way. A new Mouse wheel setting (Settings > Appearance) picks SLOW, NORMAL, FAST or FASTER.

## v0.2.28 — Beta Tag, Any-Key Mute & Privacy Page
- A BETA tag next to the app name and the version (hover it for what it means), and on the website.
- The buttons in the top bar sit in the middle of the bar, with even space above and below.
- Mute shortcut can be any key, key combination, a modifier key on its own (like Right Ctrl), or the middle or side mouse buttons. A plain letter or number works too; the app notes that the key then mutes instead of typing in other apps.
- New privacy page on the website, and updated credits and trademark notices in the app and on the website.

## v0.2.27 — Cleaner Design & Readable Studio Displays
- Fewer dropouts with RTX noise removal on laptops: while an RTX mode is chosen, Atomic Voice asks the NVIDIA driver to keep the GPU at full speed for this app only (the "Prefer maximum performance" setting). Before, the GPU could stay at its idle speed and some 10 ms audio frames finished late. Takes effect the next time the app starts; switching to another mode turns it off at the next start, and uninstalling removes it.
- Audiobook and Booth: a big RECORD button with a small status line above it.
- One look for selected options everywhere, and outlined secondary buttons.
- Settings has one way in: the top-bar menu is gone, and version and updates are now the first section of Settings.
- The top-bar HEAR button is now MONITOR. On the Output node, SEND TO and MONITOR DEVICE sit on one row, and the MONITOR on/off switch sits next to what you hear (PROCESSED / DIRECT).
- DELETE NODE is a red button at the bottom of the right column and asks once before deleting.
- Gate and other ACTIVE switches read ON / OFF. The presets panel is now CHAIN PRESETS.
- Setup guide: a darker background and a quieter "Skip setup" link.
- EDIT: a clear drop zone when no file is open.
- Settings descriptions wrap instead of being cut off; light theme grey text is easier to read.
- The EQ's scrolling waterfall is gone, so the curve and analyser are easier to read.
- Realistic displays: bigger text, the waveform's dB scale on both halves, a frequency graph with a dB scale, and bigger gate and compressor graphs.
- Resize the Audiobook waveform and the Booth frequency graph by dragging the bar under or above them (double-click resets). The Chain panel's resize bar is easier to see.
- Text and buttons line up better across the app.

## v0.2.26 — Audio Editor, PDF Books & Studio Displays
- New Visual style setting (Settings > Appearance): BLUEPRINT keeps the app's print look, REALISTIC shows standard studio displays. Hover any meter or graph and click its small BP / REAL chip to change just that one; right-click it to follow the setting again.
- Realistic waveform in Audiobook and Booth: peak envelope with an inner RMS band, a dB ruler, clipped spots in red, the ACX -3 dB peak line and the -18 to -23 dB RMS band.
- Realistic meters: peak meters with a 1.5 s hold and 20 dB/s fall-back, plus EBU R128 loudness of what apps hear: momentary, short-term, integrated (resets when you start recording, or click it), loudness range and true peak.
- Realistic Chain displays: smooth analyser and EQ curve on a labelled Hz / dB grid with coloured numbered band handles, a colour spectrogram, input/output transfer curves with a gain-reduction meter for the gate and compressor, and a clean frequency strip.
- Works in Dark and Light themes. The Blueprint look is unchanged.
- Audiobook: a long script title no longer runs into the hint above the page. The title ends in … (full name on hover) and the hint shortens or hides when there is no room.
- Hear your recordings: Audiobook remembers which take holds each sentence. The new PLAY BACK panel lists this sentence's takes (A, B, …) to compare, KEEP picks the one to use, and PLAY SENTENCE / PLAY CHAPTER play your keepers in order while the page follows along. Double-click a recorded (green-underlined) sentence to hear it; ENTER plays or stops the current sentence; SPACE stops playback.
- Playback goes to your monitor / headphones, never to the virtual mic, and is blocked while recording.
- Session takes in Audiobook and Booth each have a play button.
- WHITE PAGE shows the script as black text on white paper, in Dark or Light mode.
- Recorded sentences are remembered per book between sessions (as long as the take files are still there).
- PDF books: with the free PDF add-on (Settings > ADD-ONS, about 4 MB, PDFium from Google), PDFs open with much cleaner text, and a new PAGE view shows the real pages. READER and PAGE share one position. Follow highlights the current word and sentence on the page and scrolls with you; recorded sentences are underlined; click any word to jump there. A- / A+ zoom the page, and PREV / NEXT PAGE (or the arrow keys) step through the PDF's own pages.
- Without the add-on, PDFs still open as plain text as before.
- Scanned books: with the free SCANNED PAGES add-on (Settings > ADD-ONS, about 13 MB, PaddleOCR), pages that are only pictures are read with text recognition in the background, one page at a time, and become part of the book. Each page is only ever read once.
- Read or skip: running headers, page numbers, footnotes, captions, contents, copyright and index pages are found automatically and are not read aloud. They show dimmed on the page and in the reader, Follow passes over them, and they are left out of the sentence strip. The READ ALOUD buttons turn a whole kind back on, and right-clicking any part of a page reads or skips just that part. Choices are saved per book.
- PDF text splits into paragraphs more cleanly: headings, running headers and footnotes no longer run into the text next to them.
- New 04 // EDIT workspace (open it from the + tab): open any audio file (WAV, FLAC, MP3, M4A / M4B, OGG, AIFF) and see it as a waveform you can zoom right down to single samples.
- Select with the mouse, play the selection, then cut, copy, paste, delete, split, fade in, fade out, change the level or make it silent. Undo and redo go back as far as you need.
- Edits never change your original file. EXPORT WAV and EXPORT FLAC save a new 24-bit file next to it. Your edit is kept if you close the app and opens again where you left off.
- Dropping an audio file on the window opens it in EDIT. The EDIT button on a take opens that take there.
- FlexASIO: when your ASIO driver is FlexASIO, the INPUT panel shows its mic, audio system and buffer, and changing them restarts the mic. Any ASIO driver asking for a reset now restarts the mic by itself.
- If the virtual mic's exclusive output device is unplugged or reset, the app now notices and reconnects it instead of staying silent.
- Updates are only ever downloaded from the Atomic Voice website over a secure connection, and the update info is checked more strictly.

## v0.2.25 — Input Modes, Fewer Dropouts & Updates In The Menu
- Choosing EXCLUSIVE no longer breaks the other modes. If Windows blocks exclusive use of your mic, the app switches to LOW LATENCY and explains why.
- After an error, picking another input mode tries again right away.
- Each input mode (ASIO, LOW LATENCY, EXCLUSIVE, STANDARD) has a short explanation under its button.
- Far fewer dropouts with RTX noise removal: the virtual mic keeps a little more sound in reserve after a dropout.
- Check for updates now shows what's new, with an UPDATE NOW button right in the menu. The top bar button opens the same notes.
- Uses less CPU: the window redraws less often while it is behind other windows, and the audio thread wakes far less often.

## v0.2.24 — Setup Guide & Clearer Labels
- New setup guide on first launch: pick your mic, pick your virtual mic, then test. Run it again any time from Settings.
- SETTINGS has its own button in the top bar. The + tab now only opens workspaces, and disappears once all three are open.
- Workspace tabs keep fixed numbers: 01 CHAIN, 02 AUDIOBOOK, 03 BOOTH.
- Muted indicator stays centred while it flashes, and you resize it by dragging a corner or edge. Its shape never stretches.
- Clearer labels everywhere: delay and dropouts in the top bar, a labelled IN / OUT level meter, KEYBOARD SHIELD, VOICE DETECTION, 24-BIT / 32-BIT FLOAT, NON-FICTION.
- Booth shows a hint when there is no waveform yet. The Audiobook chapter list is wider with wrapping names, and hovering the sentence bar shows the page, chapter and first words.
- Larger explanation text.

## v0.2.23 — Settings Page, Mute Shortcut & Monitor Backups
- New Settings page (the + tab): workspaces, theme, mute shortcut, muted indicator and app options, each with its full name, a short explanation and an on/off switch.
- Themes are now DARK and LIGHT (plus AUTO). Light mode is a soft warm grey that is much easier on the eyes.
- Mute shortcut that works in any app, or none at all.
- Optional red muted indicator that stays on screen while you are muted: a MIC MUTED box or a mic icon, flashing or steady, and you can drag it anywhere and resize it. It stays sharp at any size.
- PHONES is now MONITOR, with a list of backup monitors used in order when one is unplugged. With no monitor connected, your mic and virtual mic keep working and the top bar shows NO MONITOR.
- Clicking the STUDIO REC node selects it, with OPEN AUDIOBOOK and OPEN BOOTH buttons that open those tabs properly.
- The presets panel now keeps your presets and the SAVE / RENAME / DELETE / RESET TO DEFAULTS actions in separate, labelled rows.

## v0.2.22 — Workspaces, Downloadable Speech Models & Clearer Labels
- New workspace tabs: Audiobook and Booth can be closed (×) to free their memory and reopened from the + tab. New installs start with just Chain; existing setups keep their tabs.
- The top bar has a ☰ menu with the theme, your version and Check for updates.
- Voice Follow can now use a downloadable speech model, chosen on the + page: Standard (Streaming Zipformer, about 70 MB) or High accuracy (NVIDIA Nemotron 0.6B, about 630 MB). Models download from the official sherpa-onnx release, are checked before use, and can be removed any time. Windows speech stays as the fallback.
- Fixed the window shrinking to a tiny size when restored from maximized.
- Spelled out shortened labels: RENAME, EXCLUSIVE, STANDARD, LOW LATENCY, PROCESSED, THRESHOLD, MONITOR VOL, UPDATE ERROR.

## v0.2.21 — Lighter Voice Follow, Faster Audiobook Page & Window Fixes
- Voice Follow's speech recognizer now runs only while you use it (Audiobook open, FOLLOW on, engine running) and frees its memory when you leave, minimize, or turn FOLLOW off. It always closes with the app and restarts itself if it crashes.
- The Follow badge now shows what is really happening: FOLLOW OFF, ENGINE OFF (click to start), STARTING, NO RECOGNIZER, STT FAILED, MUTED, READY, LISTENING and WORD LOCK.
- The Audiobook page no longer re-scans the whole book every frame, which greatly cuts CPU use on long books. Chapters now show a progress bar, with page range and counts on hover.
- Removed duplicate RETAKE and FILES buttons. The page bar at the bottom of Audiobook is no longer cut off.
- The window no longer reopens tiny in a corner: Atomic Voice now remembers its own size and position, and re-centres if that spot is off-screen.
- The whole title bar can be used to drag the window; on narrow windows the title-bar meters hide to keep room to grab it.
- Device hot-plug detection no longer stops after a scan that finds no devices.
- Your loaded script is stored in its own file instead of being re-saved with every settings save.

## v0.2.20 — Fix Auto-Updater Installer Launch & Tray Exit
- Fixed the `Windows cannot find '\\'` error when launching the silent updater by switching from `cmd.exe` to PowerShell `Start-Process`.
- Guaranteed clean audio shutdown and process exit before installation, even when the window is hidden in the system tray.

## v0.2.19 — Responsive Split-Pane & Rack Layout Fix
- Fixed right-side rack clipping and overflow when dragging the vertical splitter in `02 // AUDIOBOOK` and `03 // BOOTH`.
- Added strict split-pane width clamping, column clip rects, compact 22px format segmented controls (`24B`/`32F`), and responsive transport/meter/gain bar sizing.
- Capped auto-measured `ink_button` widths to `ui.available_width()` so wide labels never blow out narrow containers.

## v0.2.18 — UI Overflow Auto-Fit & Reliable Auto-Updater
- Fixed the topbar update button (`UPDATE v0.2.x`) and version numbers overflowing their box borders.
- Added automatic font-fitting and clipping across all buttons, toggles, segmented controls, scrub bars, telemetry pills, Blueprint nodes, EQ HUD, preset pills, and Audiobook/Booth transport controls.
- Fixed auto-updater reliability: bypassed stale CDN caching on manifest and installer downloads, surfaced update errors in the topbar (`UPD ERR`), stopped audio and exited cleanly even when minimized/in-tray, and delayed silent Inno Setup launch until after process exit.

## v0.2.17 — `01 // CHAIN`, `02 // AUDIOBOOK` & `03 // BOOTH` Redesign
- Renamed the top-level tabs to `01 // CHAIN`, `02 // AUDIOBOOK`, and `03 // BOOTH` (removed Zen).
- Added a collapsible **Chapter Bookbar**, per-sentence progress tracking, a clickable **Sentence Timeline Strip**, and **DROP-IN** (3s lead-in countdown directly into recording) in `02 // AUDIOBOOK`.
- Added a dedicated `03 // BOOTH` singing and vocal recording workspace with a **Lyrics Pad**, live Bayer waveform, live Frequency Activity Strip, and Vocal Transport.

## v0.2.16 — Custom Domain (`voice.lucideeper.com`)
- Migrated the download page and auto-updater to `https://voice.lucideeper.com` while keeping seamless in-place updates from previous `workers.dev` installs.

## v0.2.15 — Auto Device Hot-Plug & Reconnect
- Added automatic background audio device hot-plug detection every 2 seconds without UI stutter.
- Preserved your selected mic and output devices while temporarily unplugged so they automatically match again when reconnected.
- Added a disconnect watchdog (WASAPI error + callback stall detection) that automatically reconnects when your device is plugged back in.

## v0.2.14 — Task Manager Name Fix & Automated Builds
- Fixed Task Manager display name encoding to clean `Atomic Voice`.
- Added `AUTO-UPD` toggle in the `OUTPUT` node to opt out of startup update checks.
- Added `PRIVACY.md` and `.github/workflows/release.yml` CI release pipeline.

## v0.2.13 — Renamed Executable to AtomicVoice.exe
- Renamed the app executable from `voice.exe` to `AtomicVoice.exe`.
- Updated the installer to cleanly close and remove legacy `voice.exe` during upgrades.

## v0.2.12 — Build Hygiene & Open-Source Release
- Added dynamic Windows `VersionInfo` metadata (`FileVersion`, `ProductVersion`, `LegalCopyright`, `FileDescription`) to `voice.exe` and `AtomicVoiceSetup.exe`.
- Switched installer compression to non-solid `lzma2` and preserved standard PE metadata in release builds to reduce antivirus ML false positives.
- Added `LICENSE` (MIT) and updated `README.md` for open-source release.

## v0.2.11 — Responsive Inspector & Presets Layout
- Enforced hard pane width bounds and clipping on both sides of the inspector/presets vertical splitter so widgets never bleed across.
- Switched the EQ header toolbar and Presets action row (`SAVE`, `REN`, `DEL`, `DEFAULTS`) to wrap cleanly at any splitter width.
- Widened HPF and LPF scrub bars so values like `16.0k` never clip inside the bar.

## v0.2.10 — Single-Instance Guard
- Added Windows named mutex (`Local\AtomicVoiceSingleInstanceMutex`) so only one instance of Atomic Voice runs at a time.
- Launching Atomic Voice while it is already running (or hidden in the system tray) automatically restores and focuses the existing window instead of opening a duplicate.

## v0.2.9 — Major Memory & CPU Optimization
- **Lazy single-model noise suppression**: loads only the active model (`Fast`, `Best`, or one NVIDIA RTX mode) instead of all 5 neural networks up front; drops the previous model on switch and unloads models after ~5 seconds when Denoise is `Off`.
- **Lazy Speech-to-Text**: Windows `SpeechRecognitionEngine` only starts when the **Studio** tab is open and visible, and 16 kHz decimation is skipped otherwise.
- **Zero-idle tray & minimized mode**: skips egui layout, waveform/spectrogram rendering, and duplicate visualization DSP while hidden or minimized, and trims the Windows working set (`SetProcessWorkingSetSize`).
- **Faster spectrum & smaller binary**: doubled FFT hop to `960` samples (50 Hz update rate) and enabled `strip = "symbols"` in release builds.

## v0.2.8 — Pro EQ Axes & Live Frequency Scale
- Added full logarithmic decade grid lines (`20..20k`, highlighting `100`, `1k`, `10k`) and a left dB axis (`±18 dB` / `±12 dB`) to the parametric EQ graph.
- Added a live 48-band **Frequency Activity Strip** with logarithmic decade labels and a `PEAK <freq>` readout under the Gate, Compressor, and De-Esser graphs.
- Enlarged the default bottom inspector height and made the Gate, Compressor, and EQ graphs scale dynamically with the inspector splitter.

## v0.2.6 — Reliability & Peak Hold Meter
- Fixed preset migration and VB-Cable fallback when starting the microphone.
- Silenced audio output when a Blueprint wire is cut so raw unprocessed audio cannot leak through.
- Added `MAX dB` peak hold readout for dialing in Gate and Compressor thresholds.

## v0.2.5 — Gate Scope, Integrated Filters & Safer Presets
- Added live Gate waveform scope with Range control.
- Integrated HPF (high-pass) and LPF (low-pass) filters directly into the EQ graph.
- Added 2-step delete confirmation on presets to prevent accidental deletion.
- Fixed WASAPI VB-Cable period/quality handling for cleaner Discord audio.

## v0.2.4 — Generic I/O & Custom Presets
- Renamed device nodes to generic `INPUT` / `OUTPUT` (Standard mode default).
- Added user-creatable, renameable, and deletable custom presets.
- Replaced default OS hover boxes with themed Atomic Voice tooltips.

## v0.2.3 — Precision Sliders & Versioned Updates
- Added click-to-type exact numeric values on sliders and fixed double-click reset to default.
- Versioned update chunks on the CDN to prevent stale cache mismatches.

## v0.2.2 / v0.2.1 — Updater UX
- Moved **CHECK UPDATES** to the topbar version pill and system tray context menu.

## v0.2.0 — Installer, Cloud Auto-Updater & Persistent Tray
- Added Inno Setup Windows installer (`AtomicVoiceSetup.exe`).
- Added Cloudflare Workers chunked auto-updater with SHA-256 verification.
- Added Discord-style persistent Windows system tray icon.

## v0.1.x — Core Audio, Blueprint & Studio Foundation
- Adaptive PI clock-drift resampler to eliminate long-running mic crackling.
- Real-time AI Voice (RVC CUDA) conversion and local `voices/` folder loader.
- Real-time Voice Changer node with character presets.
- Atomic Hex branding across executable icon, Task Manager, Taskbar, System Tray, and titlebar.
- Blueprint-style zoomable/pannable node graph with corridor-routed wires and `Ctrl+Z/C/V/X/D` shortcuts.
- Native NVIDIA RTX (`RTX`, `RTX+ECHO`, `DE-ECHO`), DeepFilterNet3 (`Fast` / `Best`), RNNoise (`Light`), and neural Keyboard Shield.
- 12-band parametric EQ with live pre/post-EQ spectrogram and solo auditioning.
- WASAPI Exclusive VB-Cable output and native Windows ASIO host.
- Studio audiobook/script reader with live spoken-word highlighting and ACX mastering.
