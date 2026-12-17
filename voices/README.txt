ATOMIC VOICE — AI VOICE (RVC) MODELS FOLDER
=============================================

Drop any RVC v2 (.pth + optional .index) or .onnx character voice model here!

1. Place your `.pth` (and optional `.index`) or `.onnx` files directly in this folder,
   or inside a subfolder (for example: `voices\MyCharacter\model.pth` + `added_xxx.index`).
2. In Atomic Voice (`01 // PATCH`), click `AI VOICE` in the toolbar (or right-click
   the canvas -> `AI Voice (RVC)`).
3. Click `REFRESH`, pick your model from the dropdown, toggle `ACTIVE`, and adjust
   `PITCH` (`+12` for male -> female, `-12` for female -> male, `0` for same-gender).

Notes:
- Real-time neural voice conversion runs locally on your NVIDIA RTX GPU via `ai_voice\`.
- If the AI Engine status says `SETUP NEEDED`, click `SETUP AI ENGINE` in the inspector
  (or run `ai_voice\setup_rvc.ps1`) once to install the local Python CUDA runtime & base models.
- Responsible use: Atomic Voice ships no voice models. You are solely responsible for
  having consent and rights for any `.pth`/`.onnx` models you use.
