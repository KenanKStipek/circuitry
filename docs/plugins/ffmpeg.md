# ffmpeg

Runs local ffmpeg commands for audio/video/image processing. Subprocess-based — no shell layer, no shell injection risk.

## When to use

Transcoding, format conversion, image compositing, adding text overlays, combining media files, extracting frames, applying video/audio filters, creating slideshows or strip layouts.

## Configuration

`runtime.plugins.ffmpeg.binary` (absolute path, `~` expanded) and
`runtime.plugins.ffmpeg.env` select a specific ffmpeg build and its
process environment, replacing the default `PATH` search when set. See
[Binary tool plugins: `binary` and `env`](./binary-tools.md) for the
full picture (also covers `imagemagick` and 17 other subprocess-wrapping
plugins) — unset, behaviour is unchanged.

## Params

<!-- params: ffmpeg -->

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `input` | text | **an error** | The path of the file to convert. |
| `output` | text | **an error** | The path of the new file. Its ending says what kind. One that is there is replaced. |
| `flags` | text or list of texts | an empty text | Options for the new file, as on the command line of `ffmpeg`, such as `-vn -b:a 192k`. In a list, each entry is one word. Beside `filter_complex` or `vf_drawtext` they can't have a filter of their own, such as `-vf`. |
| `extra_inputs` | list of texts or text | none | The paths of more files to use, for instance a sound track. A text is one path. |
| `filter_complex` | text | nothing | A filter graph, in ffmpeg's own language. |
| `vf_drawtext` | mapping | nothing | Writes a text on the video. `text` is what to write; `x`, `y`, `fontsize`, `fontcolor`, `fontfile` and the others are named as in ffmpeg's `drawtext`. |
| `map` | text | ffmpeg's own choice | Which picture or sound goes into the new file, such as `0:v`. |

Only the first one of `filter_complex` and `vf_drawtext` that is there counts.

<!-- /params -->

`flags` go behind the filter on `ffmpeg`'s command line, so they are options of
the new file: `-frames:v 1` writes one picture, `-q:v 2` says how good it is. A
filter in them (`-vf`, `-filter:v`, `-lavfi`, ...) beside `filter_complex` or
`vf_drawtext` fails the step; one for the sound (`-af`) doesn't. How a
`filter_complex` scales isn't an option of the new file: `ffmpeg` ignores
`-sws_flags` there. Say it in the graph: `scale=1280:-1:flags=lanczos`.

What `vf_drawtext` can have:

- `text` (string, required) — the text to render
- `fontfile` (string) — path to .ttf font file
- `x`, `y` (string/int) — position (supports ffmpeg expressions like `(w-text_w)/2`)
- `fontsize` (int) — font size in pixels
- `fontcolor` (string) — e.g. `white`, `#FF0000`
- `box` (int) — 1 to enable background box
- `boxcolor` (string) — e.g. `black@0.6`
- `boxborderw` (int) — box padding in pixels

## Safety

Shell metacharacters (`&&`, `||`, `;`, `>`, `<`, `` ` ``, `$(`) are rejected in all params. `-y` (overwrite) is always injected automatically.

## Examples

Simple transcode:
```yaml
- type: tool
  name: convert_video
  provider: ffmpeg
  params:
    input: "{{prime.source_path.value}}"
    output: "{{prime.source_path.value}}.mp4"
    flags: "-c:v libx264 -crf 23"
```

Text overlay using drawtext:
```yaml
- type: tool
  name: add_title
  provider: ffmpeg
  params:
    input: "{{prime.image_path.value}}"
    output: "./output/titled.png"
    vf_drawtext:
      text: "{{prime.generate_title.value}}"
      fontsize: 48
      fontcolor: white
      x: "(w-text_w)/2"
      y: 50
      box: 1
      boxcolor: "black@0.6"
      boxborderw: 10
```

Multi-input composite with filter_complex:
```yaml
- type: tool
  name: combine_panels
  provider: ffmpeg
  params:
    input: "./panel_1.png"
    extra_inputs:
      - "./panel_2.png"
      - "./panel_3.png"
    output: "./output/strip.png"
    filter_complex: "[0][1][2]hstack=inputs=3"
    map: "[out]"
```
