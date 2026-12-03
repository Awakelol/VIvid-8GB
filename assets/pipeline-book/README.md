# Pipeline book

To refresh the seed, play with `VICTORY_PIPELINE_BOOK=1` through the opening
cutscene and the areas you want to cover. After exiting, take these files
from the same played cache's `pipelines` folder:

- `known-pipelines.bin`
- `known-shaders.bin`
- `early-pipelines.txt`

Store the files locally outside the repository. To seed an empty book, set
`VICTORY_BOOK_SEED` to the folder containing those files. The runner uses
the configured cache.

Keep the recorded files out of Git and release archives. They contain game-derived data and are
subject to [the repository asset policy](../../docs/asset-policy.md).
