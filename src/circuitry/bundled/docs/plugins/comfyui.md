# comfyui

Generates images via ComfyUI REST API. Supports txt2img and img2img workflows using Stable Diffusion / FLUX checkpoints.

## When to use

Image generation, illustration, visual content creation, style transfer, image-to-image transformation, character sheets, scene rendering.

## Params

<!-- params: comfyui -->

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `prompt` | text | **an error** | What the picture shows. It can also stand beside `params`, as the step's own `prompt`. |
| `model` | text | the one in your config; without one, it is needed | Which checkpoint to use, by the name of its file. It can also stand beside `params`, as the step's own `model`. |
| `negative_prompt` | text | an empty text | What the picture should not show. |
| `width` | whole number | `512` | How wide, in pixels. With a `reference_image` the picture is as large as that one. |
| `height` | whole number | `512` | How high, in pixels. |
| `steps` | whole number | `20` | How many times to work on the picture. More take longer. |
| `cfg` | number | `7.0` | How closely to follow the prompt. |
| `sampler_name` | text | `euler` | ComfyUI's name for the way to work on the picture. |
| `scheduler` | text | `normal` | ComfyUI's name for how much to change in each step. |
| `seed` | whole number | a different one each time | The same number gives the same picture again. It can't be a text, so a template can't give it. |
| `reference_image` | text | starts from nothing | The path of a picture to start from. |
| `denoise` | number | 1.0, or 0.8 with a `reference_image` | How much to change the `reference_image`: from 0, not at all, to 1, everything. |
| `workflow` | mapping | one that fits the parameters above | A whole ComfyUI workflow of your own, as its API takes it. It is used as it is: `model`, `width` and the others then do nothing. |
| `image_output` | text | the one in your config, else `path` | What to give: `path` saves the picture and gives its path, `base64` gives the picture itself as text, `url` gives its address on your ComfyUI. One of `path`, `base64` or `url`. A document from a library, and a plan that a model makes during a run, can't save the picture. A document from a library has to say `base64`; a plan can also say `url`. |
| `image_dir` | text | the one in your config, else `./output/images` | The folder to save the picture in, somewhere in the working folder. A document from a library, and a plan that a model makes during a run, can't set it. |

<!-- /params -->

With a `reference_image`, the picture is made from that one (img2img), and
`denoise` says how much of it changes.

`image_output: path` (the default) saves the image locally, under `network`
capability consent alone — only a document run by path may use it, or leave
`image_output` unset, or name `image_dir`. A limited document must pass
`image_output: base64` or `image_output: url` explicitly; a bundled or
library entry that needs a local image can be ejected (`cof eject <name>`)
and run by path instead. A document from a library only gets `base64`: a `url`
would tell it where your ComfyUI is.

## Examples

Text-to-image:
```yaml
- type: tool
  name: generate_image
  provider: comfyui
  prompt: "{{prime.expand_prompt.value}}"
  model: flux1-dev-fp8.safetensors
  params:
    width: 768
    height: 768
    steps: 20
    cfg: 3.5
    sampler_name: euler
    scheduler: beta
    image_dir: "./output/images"
```

Image-to-image with reference:
```yaml
- type: tool
  name: redraw_scene
  provider: comfyui
  prompt: "{{prime.scene_prompt.value}}"
  model: flux1-dev-fp8.safetensors
  params:
    reference_image: "{{prime.ref_sheet.value}}"
    denoise: 0.82
    width: 768
    height: 768
    steps: 20
    cfg: 3.5
    image_dir: "./output/scenes"
```
