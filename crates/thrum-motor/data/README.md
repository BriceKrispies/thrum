# Reference gait data

`reference_gaits.json` holds stride cycles averaged from real dog motion capture. The motor uses them to time and shape fast quadruped gaits (`src/reference.rs`).

The cycles are derived from the dog motion capture released with:

> H. Zhang, S. Starke, T. Komura, J. Saito. "Mode-Adaptive Neural Networks for Quadruped Motion Control". ACM Transactions on Graphics (SIGGRAPH 2018). https://github.com/sebastianstarke/AI4Animation

That data is licensed under the Creative Commons Attribution-NonCommercial 4.0 International licence (CC BY-NC 4.0, https://creativecommons.org/licenses/by-nc/4.0/). The derived cycles carry the same licence. They may not be used commercially.

Each cycle comes from the steady strides of one speed band, phase-normalised to the right hind touch-down and averaged over the strides. The cycles contain the following:

* The Froude number, speed and stride period.
* Each foot's duty factor and touch-down phase.
* Curves through the stride, each about its mean:
  * hip height, in leg lengths;
  * trunk pitch;
  * spine flexion (the chest against the pelvis);
  * head pitch and tail pitch, both relative to the trunk.
