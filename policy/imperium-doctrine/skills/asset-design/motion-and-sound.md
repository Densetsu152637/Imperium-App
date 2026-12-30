# Animation, video and sound

Role: shared. Lane: core. Load when: creating or revising animation, edited video, spoken audio or sound assets.

## Set the contract and keep the source

1. Write down what the check will compare against: duration with its tolerance, frame rate or timebase, display width, height and orientation, caption text and cue times, sound cues and the visual event each follows, spoken script, sample rate, channel layout, and the loudness target and peak ceiling. Take levels from the consumer's specification; if none exists, state the values you chose.
2. Keep the editable source apart from the export: scene or project file, separate voice, music and effect stems, caption file, script and fonts, referenced by relative paths. For generated or recorded speech and third-party media, record the origin and permitted use. Get the speaker's permission before imitating a real voice. A flattened export is no substitute for a source.
3. For edits to existing footage, keep originals intact and follow [the editable timeline](../media-analysis/video.md#prepare-the-editable-timeline).

## Check the source and the export

Run each check on the saved revision. A failed line fails the handoff: fix the source, export again and repeat the checks the fix can affect.

- **Reopen:** open a copy of the source package in another folder with the original paths unavailable. Fail on a missing, substituted or offline asset, font or plug-in, or an edit that was flattened.
- **Decode:** `ffmpeg -v error -xerror -i OUT -map "0:v?" -map "0:a?" -f null -` decodes every video and audio stream; it must exit 0 and print nothing.
- **Streams and orientation:** `ffprobe -v error -show_streams -show_format -of json OUT`. Fail on a missing or extra stream, wrong frame rate or timebase, wrong sample rate or channel count, or displayed dimensions that differ from the contract after applying any rotation metadata.
- **Decoded duration:** header durations can lie. Count video frames with `ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 OUT`, and read the last `time=` from `ffmpeg -i OUT -map 0:v:0 -f null -` and from `ffmpeg -i OUT -map 0:a:0 -f null -`. Compare the count and both times with the contract, not with each other alone. `time=` is an end time, not a decoded length, so also compare the audio stream's `start_time` with the contract. Repeat the audio command and comparisons for every contracted audio stream (`0:a:1` and so on).
- **Channels and levels:** `ffmpeg -hide_banner -i OUT -map 0:a:0 -af ebur128=peak=true -f null -` gives integrated loudness and true peak. `-af astats` in place of that filter gives each channel's figures. Repeat both for every contracted audio stream (`0:a:1` and so on). Fail on a silent channel that should carry sound, channels that are identical when stereo placement was requested, or a figure outside the target.
- **Timing, cues and captions:** compare the frames on each side of every cut, cue and caption boundary with the contract, and measure each sound onset against its visual event. Fail on text that differs from the script, clipped or covered captions, or a cue outside tolerance.
- **Actual presentation:** play the whole export in the intended consumer, watching and listening. Use [video](../media-analysis/video.md#verify-the-editable-export-and-rendition) and [audio](../media-analysis/audio.md#digestion-and-repair-loop). Probes and transcripts do not show that speech is intelligible or motion reads correctly. Report playback you could not observe as unverified, and name any substitute consumer.

If a tool is unavailable, use the editor's own inspector or another decoder and record which; otherwise leave that line unverified.

## Hand back

Give the source package, the export, the contract with the measured value beside each item, the revision and consumer checked, and every unverified line.

## Miniature case: trailhead notice

Contract: 6 s at 30 fps (180 frames), 1080 × 1920 portrait, one spoken line, a chime as the sign appears at frame 60, caption "Gate closes at dusk" on frames [60, 150), 48 kHz stereo, -16 LUFS within 1 LU, true peak at most -1 dBTP.

An export whose header says 6 s but yields 171 frames fails duration. One with 180 frames at 25 fps fails frame rate and duration. A 1920 × 1080 stream without rotation metadata fails orientation. A silent right channel, a true peak of 0.2 dBTP, a chime heard at frame 75 with a 2-frame tolerance, or a caption still visible at frame 150 each fail. Moving the source folder and finding the chime offline fails reopening even when the existing export plays correctly.
