# Quadruped motion: data, gait numbers and methods

Research for WG-4810 (part of WG-4808). It is read-only web research to feed the locomotion motor (WG-4807), the natural-motion prior and the creature look. Every number below cites a source, listed at the end with links. Machine-readable versions are in [`assets/research/quadruped_gaits.json`](../../assets/research/quadruped_gaits.json) (gait tables) and [`assets/research/datasets.json`](../../assets/research/datasets.json) (one record per dataset). Facts were checked on 2026-11-18.

The short answer:

- There is no openly licensed quadruped motion-capture set of useful size. The good dog and horse sets are research-only.
- The gait science, by contrast, is open and quantitative. It is enough to drive a procedural motor for any proportions.
- The recommendation (section 5) is therefore to build the motor on the published gait tables first. Data-driven methods should come in only as an offline reference for style, unless the licence question is settled.

## 1. Dataset catalogue

"Fit for Thrum" answers whether the licence allows use in this project as it stands, assuming the project may one day be distributed or used commercially. "Retarget" rates how well the data would transfer to procedurally generated skeletons of varying proportions, from 1 (poor) to 5 (excellent).

| Dataset | Species | Licence | Fit for Thrum | Format, skeleton | Size | Content | Retarget |
|---|---|---|---|---|---|---|---|
| AI4Animation dog (MANN) [ai4a, zhang2018] | 1 dog | CC BY-NC 4.0; repository: "not freely available for commercial use or redistribution" | Research only | BVH, 27 bones, 81 DoF, about 60 fps | About 30 min, 51 takes | Walk, pace, trot, canter, transitions, turns, jump, sit, stand, idle, lie; flat ground; no gallop | 4 |
| motion_imitation clips (Google) [mi_repo, peng2020] | Dog, retargeted to the Laikago robot | Repository Apache-2.0, but the clips derive from the CC BY-NC AI4Animation set | Unclear; treat as research only | DeepMimic-style .txt of robot joint angles, 12 leg joints | About 10 short loops | Pace, trot, backwards gaits, spin, hop-turn, side steps | 2 |
| Tencent Labrador (Lifelike Agility and Play) [han2024, tencent_repo] | 1 Labrador | LICENSE.txt says MIT; README says "for research purpose only" | Unclear; ask Tencent | BVH at 120 fps; robot-retargeted .txt | About 30 min of gaits and 9 min of stairs, 33 clips | Walk, run, walk-run, jumps, high jumps, idle, play, stairs, turns | 4 |
| RGBD-Dog [rgbd_repo, kearney2020] | 5 dogs (+2 test), mixed breeds | Academic use only, by institutional request form | Research only | BVH, 43 joints, 95 DoF, 59.94 fps, plus mesh and skinning weights | 8,346 skeleton frames (about 2.3 min) | Walk, trot, jumps over poles, on and off a table | 3 |
| PFERD [pferd_site, li2024, pferd_repo] | 5 horses, miniature Shetland to Warmblood | Repository CC BY-NC-SA 4.0; Dataverse terms not read | Research only | C3D at 240 Hz, FBX, hSMAL parameters (NPZ), 10-camera video | 46 sequences, about 58 min | Walk, backward walk, trot, canter, transitions, turns, rearing, kicking, jump, sit, lie; no gallop | 4 |
| Vienna Horse Data Collection [vhdc] | Horse | Reported as CC BY-SA 3.0, unverified (site unreachable) | Unclear | Unknown | Unknown | Unknown | ? |
| AcinoSet [acinoset_repo, joska2021] | Wild cheetahs | No licence (all rights reserved by default) | No | Multi-view video, DeepLabCut 2D keypoints, 3D trajectories (pickle) | 119,490 frames | Free running and turning at speed | 2 |
| Truebones Zoo [truebones, anytop2025] | About 75 animals | Commercial, advertised as "100% royalty-free"; licence text not read | Probably yes, once bought and the licence is read | FBX and BVH with rigged meshes, about 70 skeletons | About 1,219 clips, 147,178 frames (about 1.4 h) | Mixed artist and capture animation, not labelled by gait | 3 |
| Working-dog trotting (Liverpool) [charles2025] | 27 dogs: Labradors, shepherds, spaniels | CC BY 4.0 | Yes | Tables: spatiotemporal data, joint angles, ground forces, morphometrics (248 kB) | 27 dogs | Steady trot only; not motion clips | 1 (calibration data) |
| BADJA [badja] | Dog, horse, camel, cow, bear, tiger, cat | Annotations MIT; video under DAVIS terms | Annotations yes | JSON of 2D joints (20, tied to the SMAL model) | 9 short videos | In-the-wild walking | 1 |
| Animal3D [animal3d] | 40 mammal species | Not found; SMAL terms also apply | Unclear | Images with SMAL shape and pose | 3,379 images | Shape and pose, no motion | 1 (look only) |
| QuadFM (2026 preprint) [quadfm] | Dogs plus video and artist data | Not released | No | — | — | "Fundamental gaits" (announced) | ? |

### Notes per dataset

**AI4Animation dog (MANN).** This is the reference dataset of the field. The MANN paper gives "30 minutes of unstructured dog motion capture" with walk, pace, trot and canter, plus sitting, standing, idling, lying and jumping, captured on flat ground and doubled by mirroring. The skeleton has 27 bones and 81 degrees of freedom [zhang2018]. The training table lists 109,722 locomotion frames for 1,828.70 s, which works out to about 60 fps. Trot and canter cycles are scarce: the authors copied them 11 times to balance training [zhang2018]. The data is a direct zip download [ai4a]. It was reused by Peng et al. for robot imitation [peng2020] and by Learned Motion Matching for its dog scenario [holden2020]. One downstream project kept 191 clips (23.1 min) from its 51 takes [supermimic]. Its licence rules out commercial use [ai4a].

**Tencent Labrador.** This is a second, independent dog capture, with play and stairs, which AI4Animation lacks. It holds about 30 minutes of gaits and 9 minutes of stairs at 120 fps, in 33 raw BVH clips [han2024, tencent_repo]. The licence is contradictory: MIT in LICENSE.txt and "for research purpose only" in the README. It needs clarifying before any use.

**RGBD-Dog.** Its value is several dogs of different builds on one skeleton definition (43 joints), with meshes and skinning weights [kearney2020]. There is very little motion per gait, though. Access needs a release form signed by a staff faculty member [rgbd_repo].

**PFERD.** This set has the widest range of proportions within one species in any set found: a miniature Shetland pony through to a Swedish Warmblood. It uses 117 to 132 markers at 240 Hz and comes with fitted hSMAL shape parameters [li2024]. It covers walk, trot and canter, gait transitions and many non-locomotor behaviours, but no gallop [li2024]. The repository licence is CC BY-NC-SA 4.0 [pferd_repo].

**AcinoSet.** This is the only open 3D data of a rotary gallop at full speed with real spine motion [joska2021]. It is reconstructed from video keypoints and carries no licence [acinoset_repo]. Use it only as a visual reference.

**Truebones Zoo.** It covers many species and about 70 different skeletons, and research on topology-agnostic motion models trains on it [anytop2025]. It is also the only option found that may be licensable for commercial use [truebones]. Clip quality and gait coverage per species are unknown. It is game-asset animation, not biomechanics data.

**Liverpool working-dog trot.** This set holds no motion clips. Its value is 27 dogs' gait numbers alongside each dog's limb and body proportions, under CC BY 4.0 [charles2025]. That is exactly what is needed to calibrate how stride, duty factor and joint ranges change with build.

**Cats.** No public cat motion-capture dataset was found. Cats appear only in BADJA's 2D video (frames withheld for licensing reasons) [badja], and possibly in Truebones Zoo, which was not confirmed.

## 2. Gait parameters

Conventions follow Thrum's own (docs/gen/locomotion.md). The Froude number is Fr = v²/(g·h), with h the hip height, or leg length [griffin2004]. Each foot's touch-down phase is a fraction of the stride, relative to the left hind foot LH = 0. Asymmetrical gaits are written for a left lead. The JSON file holds the full tables with ranges and per-species values.

### 2.1 Froude-number transitions

| Transition | Froude number | Evidence |
|---|---|---|
| Walk to trot | 0.35 | Nine horses from 90 to 720 kg all switched near Fr 0.35. Absolute speed rose from 1.6 to 2.3 m/s [griffin2004]. The biped walk-run value of 0.5 does not carry over [wiki_froude]. |
| First suspension (duty factor below 0.5) | About 0.7 | Malinois dogs at about 2.0 m/s [maes2008]. |
| Trot to asymmetrical gaits | 2 to 3 | Alexander 1984, as summarised by Wikipedia; the primary paper was not read [alexander1984, wiki_froude]. Dogs' stride cycle stops shortening at about Fr 2 (4 m/s) [maes2008]. Across 30 g to 200 kg animals, the trot-gallop transition speed scales with about mass^0.22 [heglund1988]. Smaller animals switch at lower speeds and higher stride frequencies [heglund1974]. |

Dynamic similarity holds best among "cursorial" mammals, which includes most mammals over 5 kg. It holds less well between cursorial and crouched small mammals [alexander_jayes1983].

### 2.2 Per-gait table

| Gait | Froude band | Duty factor (range; typical) | Phase LH, RH, LF, RF | Suspensions |
|---|---|---|---|---|
| Walk (lateral sequence) | 0 to 0.35 | 0.47 to 0.75; 0.62 | 0, 0.5, 0.25, 0.75 (dog: LF 0.16, RF 0.67) | None |
| Trot | 0.35 to 3 | 0.33 to 0.51; 0.42 | 0, 0.5, 0.5, 0 | 0, or up to 2 when fast |
| Pace | Overlaps trot | 0.29 to 0.51; 0.40 | 0, 0.5, 0.04, 0.55 | 0, or up to 2 when fast |
| Canter (left lead) | About 1.5 to 3 (estimate) | 0.30 to 0.37; 0.35 | 0, 0.68, 0.27, 0 | 0 or 1 (gathered) |
| Transverse gallop (left lead) | Above 2 | 0.28 to 0.37; 0.30 | 0, 0.80, 0.46, 0.17 | 0 or 1 (gathered) |
| Rotary gallop (left fore, right hind lead) | Above 2, at the highest relative speeds | 0.19 to 0.30; 0.23 | 0, 0.15, 0.65, 0.47 | 1 or 2 (extended and gathered) |
| Bound | Above 2 | No gait-specific value found | 0, 0, about 0.6, about 0.6 (model value, not measured) | Up to 2 |
| Half-bound | Above 2 | No gait-specific value found | 0, 0, about 0.65, about 0.5 (model value, not measured) | Up to 2 |

Sources for each row:

- **Walk.** Duty factor 0.65 at 1 m/s and 0.47 at 3 m/s in Icelandic horses [robilliard2007]; 0.75 is a common model value [arxiv_2112_00662]. Dog phases come from APS lags FL 51, HL 50, PL 84 [maes2008]. Lateral-sequence walks with LF below 0.25 are "lateral couplets", and those from 0.25 to 0.5 are "diagonal couplets" [cartmill2002]. The walk has no suspension [maes2008].
- **Trot.** For dogs, DF = 0.635 − 0.203·ln v, which gives 0.49 at 2 m/s and 0.35 at 4 m/s [maes2008]. Horses measure 0.51 at 3 m/s, 0.39 at 4 m/s and 0.33 at 6.5 m/s [robilliard2007]. Phases: FL 51, HL 49, PL 50 [maes2008]. Suspension sp1 follows the first diagonal pair and sp2 the second, and sp2 never appears without sp1 [maes2008].
- **Pace.** For dogs, DF = 0.711 − 0.293·ln v, which gives 0.51 at 2 m/s and 0.39 at 3 m/s; phases are PL 96 [maes2008]. Horses measure 0.45 at 3 m/s and 0.29 at 8 m/s [robilliard2007].
- **Canter.** Horses measure 0.37 at 5 m/s and 0.31 at 8 m/s. In a left canter, RF lands 0.73 of a stride after LF and the hind feet are 0.32 apart [robilliard2007]; the phases assume the diagonal pair lands together. Slow gallops and canters often have no airborne phase, and fast horse gallops have a gathered one [hildebrand1977].
- **Transverse gallop.** The duty factor across mammals is about 0.29 [biancardi2012]. For dogs, DF = 0.668 − 0.215·ln v [maes2008]. Phases come from FL 29, HL 20, PL 63 [maes2008]. In horses the fore lag is 0.22 and the hind lag 0.29 [robilliard2007]. The horse's restricted spine gives gathered flight only [kamimura2021].
- **Rotary gallop.** The duty factor across mammals is about 0.23 [biancardi2012]. Fast-galloping dogs follow DF = 1.008 − 0.357·ln v, giving 0.27 at 8 m/s and 0.19 at 10 m/s [maes2008]. In fast runners the hind foot is down about 20% of the stride [hildebrand1977]. Phases come from FL 18, HL −15, PL 68 [maes2008]. It is the only dog gait in which every sequence had a suspension [maes2008]. Both suspensions appear in fast carnivore gallops [hildebrand1977], and the cheetah couples them to spine bending [kamimura2021].
- **Bound and half-bound.** The bound lands both pairs together. The half-bound lands the hind feet together and the fore feet apart. Both are used by small mammals: rodents, rabbits, marsupials and small carnivores. In these gaits the fore lead is more than three times the hind lead [hildebrand1977]. Contact intervals run from 16% to 70% of the cycle across asymmetrical gaits [hildebrand1977]. The fore-pair phase offsets in the table are model values, not measurements.

Order in time for the asymmetrical gaits:

- **Canter:** RH, then LH and RF together, then LF.
- **Transverse gallop:** RH, LH, RF, LF. The leads (LH and LF) are on the same side.
- **Rotary gallop:** LH, RH, RF, LF. The footfalls rotate around the body, and the leads are on opposite sides [maes2008, biancardi2012].

In a horse gallop the transition starts with a hind-foot contact; in a cheetah gallop it starts with a fore-foot contact [bertram2009].

How the gallop type relates to build: large animals with long proximal limb segments tend to use the transverse gallop. Rotary gallopers have longer distal segments and reach faster relative speeds. 19% of 89 species switch to the rotary gallop only at high speed [biancardi2012].

### 2.3 Stride length

- **General fit:** stride / h ≈ 2.3 · Fr^0.3 [alexander1976, via ruiz2013]. It is only approximate: observed strides can belong to speeds that differ from the prediction by up to a factor of 1.5 [ruiz2013].
- **Dogs (Malinois):** stride grows linearly with speed v in every gait, with stride in metres and v in m/s [maes2008]:

  | Gait | Stride (m) |
  |---|---|
  | Walk | 0.497 + 0.299·v |
  | Trot | 0.498 + 0.286·v |
  | Pace | 0.252 + 0.365·v |
  | Transverse gallop | 0.695 + 0.256·v |
  | Fast rotary gallop | −2.363 + 0.599·v |

  In the fast rotary gallop, the steeper slope reflects spine flexion lengthening the stride [maes2008].
- **Cycle duration:** pooled over all gaits it is 0.383 + 1.168·e^(−v) s, levelling off at about 0.4 s, and stance levels off at about 0.1 s [maes2008].
- **Cheetah:** the stride is 3.7 to 5.0 m, with a mean of 4.4 m [hildebrand1961]. Stride frequency reaches up to 4.0 Hz [hudson2012].
- **Scaling across species:** at equivalent speeds, stride frequency scales with about mass^−0.15 [heglund1988].

### 2.4 Spine, head and load

**Spine.**

- **Cheetah:** chest-to-rump length when flexed is about 67% of the extended length. Spine motion adds about 15 in (0.38 m) of travel twice per stride, worth about 6 mph (2.7 m/s) at speed [hildebrand1961]. The spine is flexed in the gathered flight and extended in the extended flight [kamimura2021].
- **Horse:** thoracolumbar flexion-extension range is about 4° at walk and 9° at canter, and pelvic pitch is 7° at walk and 15 to 16° at canter. Both are smallest at trot [egenvall2023].
- **Small mammals:** 7 ± 1 presacral joints bend, with the amplitude increasing toward the tail. Peak flexion comes from late swing to touch-down, and peak extension in the first third of swing [schilling2006].

**Head and neck (horses).** Pitch excursion of the head, neck and trunk at walk, trot and canter [dunbar2008]:

| | Walk | Trot | Canter |
|---|---|---|---|
| Head | 9° | 5° | 10° |
| Neck | 10° | 4° | 8° |
| Trunk | 6° | 2° | 8° |

The ear rises and falls 12 cm at walk, 9 cm at trot and 23 cm at canter. Head-pitch frequency peaks at 1.2 to 1.5 Hz. The neck isolates the head from the trunk, so a trot carries the head almost level [dunbar2008].

**Load.** At high speed the hind limbs carry most of the weight: 70% in a cheetah at 18 m/s and 62% in a greyhound [hudson2012].

### 2.5 Top speed against size

- Across 106 mammals, top speed scales with about mass^0.17, but the curve bends: the fastest size is about 119 kg. Within carnivores, artiodactyls or rodents, top speed is roughly independent of mass [garland1983].
- Across 474 species, the relationship is hump-shaped, because acceleration time is finite [hirt2017].
- Speed in body lengths per second is nearly flat with mass in small mammals and falls steeply in large ones [iriarte2002].
- Sustained trot and gallop speeds scale with about mass^0.2 [heglund1988].

### 2.6 Comparison with Thrum's current pattern table

The comparison is with `crates/thrum-gen-locomotion/src/pattern.rs` and `docs/gen/locomotion.md`. It is offered as input to WG-4807, not as a change.

- **Bands.** The auto bands (walk below Fr 0.4, trot 0.6 to 2.2, run above 2.6) agree with the literature if L is a hip-height-like length. The walk-trot band could sit lower, near 0.35 [griffin2004].
- **Phases.** The walk, trot, pace and bound phases match the measured structure. The walk lag of 1/(2N) gives LF = 0.25.
- **Stride constant per gait.** Thrum's stride per leg length is constant within a gait: walk 0.9, trot 1.25, run 1.6. Measured strides grow with speed within every gait [maes2008], roughly as 2.3·Fr^0.3 in hip heights [alexander1976]. That formula gives 1.42 at Fr 0.2, 2.3 at Fr 1 and 3.2 at Fr 3. Unless L differs from hip height, Thrum's strides look short and its cadence correspondingly high.
- **No canter or gallop.** Thrum's `run` is a flying trot (lag 0.5, pair 0.5). The literature's top gaits are asymmetrical, and the canter, transverse and rotary gallop rows above can be added as patterns. They need a per-foot phase vector, which the current two-number (lag, pair) form cannot express.
- **No spine.** Spine flexion carries a large share of gallop stride in cheetahs [hildebrand1961] and in small mammals [schilling2006]. The motor would need a spine flexion channel tied to the gathered and extended flights.

## 3. Methods that turn data into controllers or style priors

| Method | What it needs | Training | Runtime | Fit with Thrum's deterministic 60 Hz tick |
|---|---|---|---|---|
| Motion matching [clavet2016, holden2020] | A database of clips with foot contacts and trajectories, 10s of minutes upward | None: a feature database and nearest-neighbour search | Memory grows with data: the LMM paper measures the dog set at about 137 MB for plain motion matching | Deterministic if the search and tie-breaks are. Needs data on the same skeleton as the creature, so it does not suit procedurally varying proportions without per-creature retargeting. |
| Learned Motion Matching [holden2020] | As above | Compressor, stepper and projector networks per dataset | Read from its Table 3: the dog falls from about 137 MB to about 6.5 MB, and a keyframed bear augmented to 700,000 frames from about 996 MB to about 7 MB | Deterministic feed-forward inference, if float operations are fixed. Same skeleton limitation. |
| Phase-functioned neural network [holden2017] | Phase-labelled clips; for quadrupeds a single phase variable aligns badly across gaits, leaving stiff back legs and foot skating [zhang2018] | GPU training | Small fully connected network | Deterministic, but tied to one skeleton. |
| Mode-adaptive neural network [zhang2018] | About 30 min of unlabelled dog mocap; no phase or gait labels | 20 h (4 experts) or 30 h (8 experts) on a GTX 970 [zhang2018, mann_slides] | 2 ms per frame on one CPU thread, 22 MB with 8 experts; reaches walk, pace, trot and canter by speed: 0.5, 1.1, 1.9 and 3.3 m/s [zhang2018] | Kinematic and autoregressive, so it can run inside a fixed tick. Bound to the training skeleton and to that dog's proportions. |
| Periodic autoencoder / DeepPhase [starke2022] | Unstructured clips; learns a multi-dimensional phase manifold | GPU training | Used as a feature for motion matching or neural controllers; the released code includes a quadruped demo | The phase channels could drive Thrum's per-foot clocks. A skeleton-agnostic variant has since been proposed [funphase2025]. |
| Adversarial motion priors, AMP [peng2021] | Unstructured clips, physics simulation and a task reward | 100 to 300 million samples, about 30 to 140 h on 16 CPU cores per policy; a 64-DoF dog was shown trotting and cantering [peng2021] | Policy queried at 30 Hz to drive PD controllers [peng2021] | Needs a physics-driven character; Thrum's motor is kinematic. RL training is not deterministic in practice, though inference is. |
| Motion imitation and RL tracking [peng2020, han2024] | Retargeted clips per target body | About 200 million samples per policy [peng2020]; 2 V100 GPUs for 2 days for Tencent's primitive controller [han2024] | Small policy | Same as AMP. A policy is retrained for each new body, which conflicts with generated proportions. |
| Physics-based gait controllers without data [coros2011] | Gait graphs and hand-set parameters, checked against filmed dog motion | No learning | Real time | Close to Thrum's design: gait graphs, a two-leg-frame model and a flexible spine. It produced walk, trot, pace, canter, transverse and rotary gallop, jumps, sit and lie from parameters alone [coros2011]. |
| Style generalisation to new animals [wampler2014] | A few reference gaits of other species | Offline inverse optimisation | Offline trajectory optimisation per new animal | Predicts a gait for a new body shape from style parameters learned on reference animals. That is the "procedural proportions" problem directly, but it is offline. |

## 4. Uncertainties

- **Licences.**
  - Tencent's data states two incompatible terms.
  - The PFERD Dataverse record's own terms were not readable.
  - The VHDC licence (CC BY-SA 3.0) comes from a search summary while the site was down.
  - The Truebones licence text was not read.
  - The motion_imitation clips are Apache-2.0 code but derived from CC BY-NC data.
- **Bound and half-bound fore-pair phase offsets** are model values. No measured lag was found in the sources read.
- **The canter Froude band** is estimated; the horse study gave speeds without leg length [robilliard2007].
- **Derived phases.** Maes et al. lags were converted to per-foot phases on the stated assumption that h1 is ipsilateral to f1. One extracted regression (the lateral-walk duty factor) is implausible and was not used [maes2008]. Horse duty factors were computed from tabled stance and stride means by the page summariser [robilliard2007].
- **Secondary sources.** The trot-gallop band Fr 2 to 3 comes through a secondary summary of Alexander 1984. The stride formula comes through Ruiz and Torices's quotation of Alexander 1976. Hildebrand's cheetah numbers come from excerpts.
- **Species-specific values.** Most phase and duty numbers are from Malinois dogs or Icelandic horses. They are species-specific and may differ for very long-bodied or crouched creatures [alexander_jayes1983].

## 5. Recommendation for Thrum

**Data.** For now, use no motion-capture data as a runtime or training input. The usable datasets (AI4Animation dog, PFERD, RGBD-Dog) are non-commercial, and Tencent's terms conflict.

- Use the CC BY 4.0 Liverpool working-dog data [charles2025] and the published tables in section 2 as calibration data.
- Keep the AI4Animation dog [ai4a] and PFERD [li2024] as local, private visual references: side-by-side renders to judge naturalness, never shipped or baked into the product.
- If a commercially safe clip library becomes necessary, evaluate Truebones Zoo's licence first [truebones].

**Method.** Stay with a procedural, deterministic motor in the spirit of Coros et al. [coros2011], parameterised by the gait tables. Its parameters are Froude-indexed pattern selection, per-foot phase vectors, duty and stride as functions of Froude number, and spine and head channels. This needs no data, and it works for any proportions by construction. Learned priors (MANN, AMP) would each tie the motion to one skeleton or need retraining per body, which conflicts with generated creatures.

**First steps, in dependency order:**

1. Turn `assets/research/quadruped_gaits.json` into the motor's pattern source:
   - replace the two-number (lag, pair) form with a per-foot phase vector;
   - add canter, transverse gallop and rotary gallop.
2. Make stride grow with speed within a gait (2.3·Fr^0.3 in hip heights), and let duty factor fall with ln(speed) as in the dog regressions. Check what `L` means against hip height first. This step depends on step 1 only for the new gaits.
3. Add a spine flexion channel driven by the gathered and extended flight timing, plus head and neck counter-pitch with the horse amplitudes as defaults. This depends on step 1's phase vectors.
4. Add an acceleration directive ("pick up speed until you're in a full sprint"). It walks Froude number up through walk, trot, canter and gallop, with hysteresis at the bands, and changes speed only at stride boundaries. This depends on steps 1 to 3.
5. Judge the result against private renders of the AI4Animation dog clips at matched Froude numbers. Optionally fit Thrum's free constants to the Liverpool morphometric data. This needs step 4.

## Sources

Datasets:

- [ai4a] AI4Animation repository and licence statement: https://github.com/sebastianstarke/AI4Animation ; data https://starke-consult.de/AI4Animation/SIGGRAPH_2018/MotionCapture.zip
- [zhang2018] H. Zhang, S. Starke, T. Komura, J. Saito. Mode-Adaptive Neural Networks for Quadruped Motion Control. ACM TOG 37(4):145, 2018. https://doi.org/10.1145/3197517.3201366 (PDF: https://github.com/sebastianstarke/AI4Animation/blob/master/Media/SIGGRAPH_2018/Paper.pdf)
- [mann_slides] H. Zhang et al., MANN presentation slides (expert counts, training time): https://www.sambuz.com/doc/mode-adaptive-neural-networks-for-quadruped-motion-control-presentation-1014729
- [supermimic] supermimic-quadruped source table: https://github.com/Houserz/supermimic-quadruped
- [mi_repo] google-research/motion_imitation: https://github.com/google-research/motion_imitation
- [peng2020] X. B. Peng et al. Learning Agile Robotic Locomotion Skills by Imitating Animals. RSS 2020. https://arxiv.org/abs/2004.00784
- [han2024] L. Han et al. Lifelike Agility and Play in Quadrupedal Robots using Reinforcement Learning and Generative Pre-trained Models. Nature Machine Intelligence 2024. https://arxiv.org/abs/2308.15143
- [tencent_repo] https://github.com/Tencent-RoboticsX/lifelike-agility-and-play
- [rgbd_repo] https://github.com/CAMERA-Bath/RGBD-Dog
- [kearney2020] S. Kearney et al. RGBD-Dog: Predicting Canine Pose from RGBD Sensors. CVPR 2020. https://arxiv.org/abs/2004.07788
- [pferd_site] https://celiali.github.io/PFERD ; [pferd_repo] https://github.com/Celiali/PFERD ; Dataverse https://doi.org/10.7910/DVN/2EXONE
- [li2024] C. Li et al. The Poses for Equine Research Dataset (PFERD). Scientific Data 2024. https://doi.org/10.1038/s41597-024-03312-1
- [vhdc] Vienna Horse Data Collection: https://horse.cs.uni-bonn.de/vhdc-home.html
- [acinoset_repo] https://github.com/African-Robotics-Unit/AcinoSet ; [joska2021] D. Joska et al. AcinoSet. ICRA 2021. https://arxiv.org/abs/2103.13282
- [truebones] Truebones FBX/BVH Zoo: https://truebones.gumroad.com/l/skZMC
- [anytop2025] AnyTop: Character Animation Diffusion with Any Topology. https://arxiv.org/abs/2502.17327
- [charles2025] J. P. Charles et al. The biomechanics of working dog locomotion I: Steady-state trotting. J Exp Biol 2025. https://doi.org/10.1242/jeb.250523 ; data https://datacat.liverpool.ac.uk/3038/
- [badja] https://github.com/benjiebob/BADJA
- [animal3d] J. Xu et al. Animal3D. ICCV 2023. https://arxiv.org/abs/2308.11737
- [quadfm] QuadFM (preprint 2026): https://arxiv.org/abs/2603.24021

Gait science:

- [alexander1976] R. McN. Alexander. Estimates of speeds of dinosaurs. Nature 261:129-130, 1976. https://doi.org/10.1038/261129a0
- [ruiz2013] J. Ruiz, A. Torices. Humans running at stadiums and beaches and the accuracy of speed estimations from fossil trackways. Ichnos 2013. https://www.originalwisdom.com/wp-content/uploads/bsk-pdf-manager/2019/03/Ruiz-and-Torices_2013_Humans-running-at-stadiums-and-beaches-and-the-accuracy-of-speed-estimation-from-fossil-trackways.pdf
- [alexander1984] R. McN. Alexander. The gaits of bipedal and quadrupedal animals. IJRR 3(2):49-59, 1984. https://doi.org/10.1177/027836498400300205
- [wiki_froude] Wikipedia, Froude number: https://en.wikipedia.org/wiki/Froude_number
- [alexander_jayes1983] R. McN. Alexander, A. S. Jayes. A dynamic similarity hypothesis for the gaits of quadrupedal mammals. J Zool 201:135-152, 1983. https://doi.org/10.1111/j.1469-7998.1983.tb04266.x
- [griffin2004] T. M. Griffin et al. Biomechanical and energetic determinants of the walk-trot transition in horses. J Exp Biol 207, 2004. https://doi.org/10.1242/jeb.01277
- [maes2008] L. D. Maes et al. Steady locomotion in dogs. J Exp Biol 211:138-149, 2008. https://doi.org/10.1242/jeb.008243
- [robilliard2007] J. J. Robilliard, T. Pfau, A. M. Wilson. Gait characterisation and classification in horses. J Exp Biol 210:187-197, 2007. https://doi.org/10.1242/jeb.02611
- [biancardi2012] C. M. Biancardi, A. E. Minetti. Biomechanical determinants of transverse and rotary gallop in cursorial mammals. J Exp Biol 215:4144-4156, 2012. https://doi.org/10.1242/jeb.073031
- [bertram2009] J. E. A. Bertram, A. Gutmann. Motions of the running horse and cheetah revisited. J R Soc Interface 6:549-559, 2009. https://doi.org/10.1098/rsif.2008.0328
- [hildebrand1977] M. Hildebrand. Analysis of asymmetrical gaits. J Mammal 58:131-156, 1977. https://doi.org/10.2307/1379571
- [hildebrand1961] M. Hildebrand. Further studies on locomotion of the cheetah. J Mammal 42, 1961. https://www.originalwisdom.com/wp-content/uploads/bsk-pdf-manager/2019/04/Hildebrand_1961_Further-Studies-on-Locomotion-of-the-Cheetah.pdf
- [cartmill2002] M. Cartmill, P. Lemelin, D. Schmitt. Support polygons and symmetrical gaits in mammals. Zool J Linn Soc 136:401-420, 2002. https://www.originalwisdom.com/wp-content/uploads/bsk-pdf-manager/2019/10/Cartmill-et-al_2002_Support-polygons-and-symmetrical-gaits-in-mammals.pdf
- [arxiv_2112_00662] A general locomotion control framework for multi-legged locomotors. https://arxiv.org/abs/2112.00662
- [kamimura2021] T. Kamimura et al. Dynamical determinants enabling two different types of flight in cheetah gallop. Sci Rep 11, 2021. https://doi.org/10.1038/s41598-021-88879-0
- [schilling2006] N. Schilling, R. Hackert. Sagittal spine movements of small therian mammals during asymmetrical gaits. J Exp Biol 209:3925-3939, 2006. https://doi.org/10.1242/jeb.02400
- [egenvall2023] A. Egenvall, H. Engström, A. Byström. Back motion in unridden horses in walk, trot and canter on a circle. Vet Res Commun 2023. https://doi.org/10.1007/s11259-023-10132-y
- [dunbar2008] D. C. Dunbar et al. Stabilization and mobility of the head, neck and trunk in horses during overground locomotion. J Exp Biol 211:3889-3907, 2008. https://doi.org/10.1242/jeb.020578
- [hudson2012] P. E. Hudson, S. A. Corr, A. M. Wilson. High speed galloping in the cheetah and the racing greyhound. J Exp Biol 215:2425-2434, 2012. https://doi.org/10.1242/jeb.066720
- [heglund1974] N. C. Heglund, C. R. Taylor, T. A. McMahon. Scaling stride frequency and gait to animal size: mice to horses. Science 186:1112-1113, 1974. https://doi.org/10.1126/science.186.4169.1112
- [heglund1988] N. C. Heglund, C. R. Taylor. Speed, stride frequency and energy cost per stride. J Exp Biol 138:301-318, 1988. https://doi.org/10.1242/jeb.138.1.301
- [garland1983] T. Garland Jr. The relation between maximal running speed and body mass in terrestrial mammals. J Zool 199:157-170, 1983. https://biologyfiles.ucr.edu/people/faculty/Garland/Garl1983_JZL.pdf
- [hirt2017] M. R. Hirt et al. A general scaling law reveals why the largest animals are not the fastest. Nat Ecol Evol 1, 2017. https://doi.org/10.1038/s41559-017-0241-4
- [iriarte2002] J. Iriarte-Díaz. Differential scaling of locomotor performance in small and large terrestrial mammals. J Exp Biol 205:2897-2908, 2002. https://doi.org/10.1242/jeb.205.18.2897

Methods:

- [clavet2016] S. Clavet. Motion Matching and The Road to Next-Gen Animation. GDC 2016. https://www.gdcvault.com/play/1023280/Motion-Matching-and-The-Road
- [holden2020] D. Holden, O. Kanoun, M. Perepichka, T. Popa. Learned Motion Matching. ACM TOG 39(4), 2020. https://theorangeduck.com/media/uploads/other_stuff/Learned_Motion_Matching.pdf
- [holden2017] D. Holden, T. Komura, J. Saito. Phase-Functioned Neural Networks for Character Control. ACM TOG 36(4), 2017. https://doi.org/10.1145/3072959.3073663
- [starke2022] S. Starke, I. Mason, T. Komura. DeepPhase: Periodic Autoencoders for Learning Motion Phase Manifolds. ACM TOG 41(4), 2022. https://i.cs.hku.hk/~taku/deepphase.pdf
- [funphase2025] FunPhase: A Periodic Functional Autoencoder for Motion Generation. https://arxiv.org/abs/2512.09423
- [peng2021] X. B. Peng, Z. Ma, P. Abbeel, S. Levine, A. Kanazawa. AMP: Adversarial Motion Priors for Stylized Physics-Based Character Control. ACM TOG 40(4), 2021. https://arxiv.org/abs/2104.02180
- [coros2011] S. Coros, A. Karpathy, B. Jones, L. Reveret, M. van de Panne. Locomotion Skills for Simulated Quadrupeds. ACM TOG 30(4), 2011. https://www.cs.ubc.ca/~van/papers/2011-TOG-quadruped/index.html
- [wampler2014] K. Wampler, Z. Popović, J. Popović. Generalizing locomotion style to new animals with inverse optimal regression. ACM TOG 33(4), 2014. https://grail.cs.washington.edu/projects/inverse_locomotion
