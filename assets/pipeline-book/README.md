# Pipeline book

To refresh the seed, play with `VICTORY_PIPELINE_BOOK=1` through the opening
cutscene and the areas you want to cover. After exiting, take these files
from the same played cache's `pipelines` folder:

- `known-pipelines.bin`
- `known-shaders.bin`
- `early-pipelines.txt`

Place the files beside this README in the launcher's distribution staging
folder, under `assets/pipeline-book/`. The default launcher cache is
`%USERPROFILE%\Saved Games\KLBF Lab\cache`, unless overridden with `-Cache`.
The runner uses the configured Victory cache. To seed an empty book from a
different launcher, set `VICTORY_BOOK_SEED` to the folder containing the files.

Keep the recorded files out of Git. They contain game-derived data and are
subject to [the repository asset policy](../../docs/asset-policy.md).
