//! Built-in offline content for the Suna visual encyclopedia app.
//!
//! Ten demo articles, no network, no allocation and no bitmaps: the picture
//! for every article is described by an `ArtSpec`, which the shell draws
//! procedurally (header image and card art share the same spec).
//!
//! `ArtSpec::shape` selects the drawing style:
//!
//! | code | drawing                                                    |
//! |------|------------------------------------------------------------|
//! | 0    | concentric rings                                            |
//! | 1    | rolling waves / flowing bands                               |
//! | 2    | hexagon grid                                                |
//! | 3    | vertical or diagonal stripes                                |
//! | 4    | soft blobs                                                  |
//! | 5    | mountain peaks                                              |
//! | 6    | honeycomb cells                                             |
//! | 7    | starfield                                                   |
//!
//! `c1` is the background, `c2` the dominant motif colour and `c3` the
//! highlight; all three are `0x00RRGGBB` literals chosen to match the topic.

/// Procedural drawing recipe for an article's art.
pub struct ArtSpec {
    /// One of the eight shape codes documented at the top of this file.
    pub shape: u8,
    /// Background colour, 0x00RRGGBB.
    pub c1: u32,
    /// Main motif colour, 0x00RRGGBB.
    pub c2: u32,
    /// Highlight colour, 0x00RRGGBB.
    pub c3: u32,
}

/// One encyclopedia article. `related` holds ids of other entries.
pub struct Article {
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub art: ArtSpec,
    pub body: &'static [&'static str],
    pub related: &'static [&'static str],
}

pub static ARTICLES: [Article; 10] = [
    Article {
        id: "space",
        title: "Space",
        subtitle: "Where stars are born and galaxies drift apart",
        art: ArtSpec { shape: 7, c1: 0x000B_1026, c2: 0x006C_5CE7, c3: 0x00F5_F3FF },
        body: &[
            "Space is not entirely empty: between the stars there is a thin gas, dust, magnetic fields and radiation, but the distances are so vast that a cubic metre of interstellar space holds fewer atoms than the best vacuum we can build in a laboratory on Earth. Because matter is so sparse, light can travel for billions of years without being absorbed, which is why looking outward also means looking backwards in time.",
            "Stars are spheres of plasma held together by their own gravity. In the core, hydrogen fuses into helium and releases the energy that eventually escapes as light. A star like the Sun converts about four million tonnes of matter into energy every second, and it has done so for four and a half billion years, which is the reason the Earth has liquid water and a stable climate.",
            "The scale of space defeats intuition. Light crosses the Earth in a seventh of a second, reaches the Moon in about 1.3 seconds, and needs eight minutes to arrive from the Sun. The nearest star system, Alpha Centauri, is four light years away, and the Milky Way spans roughly a hundred thousand light years, so every map of our galaxy is also a picture of the distant past.",
            "Most of what the universe contains has never been seen. Galaxies rotate too quickly for their visible matter alone, so astronomers infer dark matter from the motion, and the expansion of space itself is accelerating, which is attributed to an even less understood dark energy. Together they account for about ninety-five percent of the contents of the cosmos.",
        ],
        related: &["telescopes", "aurora", "volcanoes"],
    },
    Article {
        id: "oceans",
        title: "Oceans",
        subtitle: "The salt water engine that shapes our climate",
        art: ArtSpec { shape: 1, c1: 0x000B_3B5C, c2: 0x001E_88A1, c3: 0x00BF_E9F2 },
        body: &[
            "The oceans cover about seventy-one percent of the planet's surface and hold roughly ninety-seven percent of its water. Sunlight only penetrates the upper two hundred metres, so most of the volume is permanently dark, cold and under enormous pressure. Even so, the sea floor is not a desert: it hosts chemical vents, slow-growing corals and bacteria that live without sunlight at all.",
            "Seawater moves in a global system of currents driven by wind, temperature and salinity. Warm surface water flows away from the equator, cools, becomes denser and sinks near the poles, and the deep return flow takes centuries to complete a circuit. This circulation carries heat around the planet, so the ocean moderates the climate of entire continents.",
            "Life in the sea begins with plankton: drifting algae and bacteria that photosynthesise near the surface. They produce a large share of the oxygen in the air and form the base of a food web that reaches whales, seabirds and people. Fisheries depend on the same plankton, which is why changes in water temperature ripple through the whole chain.",
            "Pressure increases by one atmosphere for every ten metres of depth, so at the bottom of the Mariana Trench a square centimetre carries more than a tonne of water. Only a handful of vehicles have reached that depth, and they map the sea floor with sound rather than light, because sound travels for kilometres through water where a lamp reaches only a few dozen metres.",
        ],
        related: &["corals", "volcanoes", "cities"],
    },
    Article {
        id: "chips",
        title: "Chips",
        subtitle: "Billions of switches grown on a slice of sand",
        art: ArtSpec { shape: 2, c1: 0x0031_3B3F, c2: 0x00C9_8A3C, c3: 0x002E_7D46 },
        body: &[
            "A modern processor is a slice of purified silicon, a few millimetres thick, on which billions of transistors are built in layers. Each layer is drawn by shining ultraviolet light through a mask onto a light-sensitive film, and the finished pattern is etched away. The smallest features are only a few dozen atoms wide, so the whole factory must be cleaner and steadier than a hospital.",
            "A transistor is a switch with no moving parts: a voltage on a gate lets current flow through a channel of silicon, and removing the voltage stops it. Grouped in their billions, these switches compute, store and move data. Because they are made together on one crystal, they behave alike and can be clocked at billions of cycles per second.",
            "Building the factories costs more than building the chips. A single fabrication plant can cost tens of billions, needs enormous amounts of purified water and electricity, and takes years to tune. That is why so few companies make leading-edge processors, and why a drought, an earthquake or a trade dispute can delay products worldwide.",
            "Physics limits how small a switch can get. Below a few nanometres, current leaks through closed gates and heat becomes hard to remove, so designers now gain speed by stacking layers, packing chips closer together and specialising circuits for single jobs. A graphics chip and a phone chip are different shapes for exactly that reason.",
        ],
        related: &["telescopes", "cities", "space"],
    },
    Article {
        id: "cities",
        title: "Cities",
        subtitle: "The dense human habitat and the networks beneath it",
        art: ArtSpec { shape: 3, c1: 0x0024_2E3E, c2: 0x00F2_B45C, c3: 0x005D_7FA8 },
        body: &[
            "Cities are the densest thing people build. A square kilometre of a modern city can hold more residents than a whole rural district, and that density is the point: it shortens trips, shares pipes and wires, and lets thousands of strangers trade with each other every day. The first cities appeared with agriculture, when stored grain needed walls and record keepers.",
            "The layout of a city decides how it feels to walk through. A grid is easy to navigate and easy to extend, a radial plan puts everything a short distance from the centre, and an organic plan follows a river or a hill. Streets, blocks and squares also decide where wind blows, where noise collects and where trees can grow.",
            "Under the pavement runs a second city: water mains, sewers, gas, electricity, fibre and tunnels. Each network was built in a different decade and repairs disturb the others, which is why a road can be opened twice in one year. Water supply and waste removal matter most, because a city without them cannot grow at all.",
            "Stone, asphalt and concrete absorb sunlight and release it slowly, so a large city is often several degrees warmer than the fields around it. Green roofs, shade trees, pale surfaces and open water all reduce that heat island, and the same measures help with the heavy rain that follows warmer air.",
        ],
        related: &["chips", "pyramids", "oceans"],
    },
    Article {
        id: "volcanoes",
        title: "Volcanoes",
        subtitle: "Where the inside of the planet reaches the sky",
        art: ArtSpec { shape: 5, c1: 0x0022_1C1A, c2: 0x00FF_6A2B, c3: 0x008C_8A88 },
        body: &[
            "A volcano is a place where material from the interior of a planet reaches the surface. Most sit above the boundaries of tectonic plates, where one plate sinks under another, or above a plume of hot rock that has risen for millions of years. The magma is molten rock mixed with gas, and the gas decides whether the eruption is a slow flow or an explosion.",
            "Runny, gas-poor lava flows calmly and builds broad shields, as in Hawaii. Thick, gas-rich magma traps pressure until it shatters into ash and pumice, as at Vesuvius. The difference matters to the people nearby: flows are slow enough to avoid, while ash clouds, mudflows and sudden blasts give almost no warning at all.",
            "Volcanic ash weathers into unusually fertile soil, so farmers have settled on the slopes of dangerous mountains for thousands of years. The same slopes also bring landslides, lahars and poisoned air. Scientists now measure swelling, small quakes and gas output to forecast eruptions, and evacuation orders are usually based on those readings.",
            "Very large eruptions push sulphur gases into the upper atmosphere, where they form a haze that reflects sunlight and cools the whole planet for a year or two. The 1815 eruption of Tambora caused the 'year without a summer', with crop failures across Europe and North America, which shows how far a single mountain can reach.",
        ],
        related: &["oceans", "space"],
    },
    Article {
        id: "bees",
        title: "Bees",
        subtitle: "The pollinators that quietly feed the world",
        art: ArtSpec { shape: 6, c1: 0x00E8_A93B, c2: 0x0021_1A0E, c3: 0x00F7_EAD0 },
        body: &[
            "Bees are flying insects that feed on nectar and pollen and, in doing so, move pollen between flowers. That service pollinates a large share of the fruit, nuts and vegetables people eat. There are tens of thousands of species, most of them solitary, each female building her own nest, and only a few of them live in large colonies.",
            "A honeybee colony behaves like a single organism: one queen lays eggs, thousands of female workers forage, nurse and guard, and a few males exist only to mate. Workers communicate the direction and distance of good flowers with a waggle dance performed in the dark of the hive, and the whole colony survives winter on stored honey.",
            "Bee populations have declined in many regions. Parasitic mites, viruses, pesticides, the loss of wildflowers and the spread of monoculture farms all play a part, and no single cause explains every disappearance. Because colonies are managed, beekeepers can replace losses, but wild pollinators have no such help.",
            "The simplest help is more flowers over a longer season, in gardens, along roads and between fields. Nesting sites matter as much as food: bare ground, dead wood and hollow stems serve the species that cannot build wax combs. Reducing pesticide use at flowering time removes a second pressure at almost no cost.",
        ],
        related: &["pyramids", "corals", "cities"],
    },
    Article {
        id: "pyramids",
        title: "Pyramids",
        subtitle: "The largest stone structures ever raised by hand",
        art: ArtSpec { shape: 5, c1: 0x00C9_A227, c2: 0x00E8_C987, c3: 0x003A_6E9E },
        body: &[
            "Pyramids are the largest stone structures ever raised by hand. The Egyptian pyramids at Giza were built about four and a half thousand years ago from millions of blocks, cut, dragged and lifted without wheels, pulleys or iron tools. Each was a tomb for a king, and the shape pointed toward the sun and the stars.",
            "The builders used ramps, sledges, levers and enormous organisation. Quarries were opened beside the site, stone was moved on wet sand to reduce friction, and crews lived in planned settlements with bakeries and breweries. Records of wages and rations survive, so the work was paid labour rather than the slavery of legend.",
            "Pyramids were built independently in several parts of the world. Mesoamerican temples are stepped platforms with a shrine on top, used for ritual and astronomy. Nubian pyramids in Sudan are steeper and far more numerous. The shared shape probably comes from what a tall structure needs: a wide base and a stable slope.",
            "What survives today is the stone skeleton. The white limestone casing of Giza was quarried away for later buildings, and the whole plateau has been a quarry, a fortress and a suburb since. Conservation now competes with tourism, rising groundwater and the desert wind.",
        ],
        related: &["cities", "bees"],
    },
    Article {
        id: "aurora",
        title: "Aurora",
        subtitle: "Light made where the solar wind meets our sky",
        art: ArtSpec { shape: 1, c1: 0x0008_182E, c2: 0x003F_E08B, c3: 0x008A_6BFF },
        body: &[
            "An aurora is light produced high in the atmosphere when charged particles from the Sun follow the Earth's magnetic field and collide with gas. Oxygen glows green and red, nitrogen blue and purple, and the colours stack with altitude, which is why curtains of light appear to hang above the horizon.",
            "The particles come from the solar wind, a stream of plasma that blows constantly, and from coronal mass ejections, which arrive in bursts after a solar flare. The magnetic field bends them toward the poles, so auroras circle the Arctic and Antarctic. A big storm pushes the oval south, and then the light is seen far from the poles.",
            "Most auroras glow between a hundred and three hundred kilometres up, though red oxygen emission can reach six hundred. The curtains look close because there is no reference to judge distance. Their shapes come from waves travelling along the field, so an aurora ripples like a flag in a current of air.",
            "The same particles and currents disturb technology. They charge spacecraft, heat the upper atmosphere and drive currents in power lines, pipelines and radio paths. Forecasters watch the Sun and the solar wind so that satellites, airlines and grid operators can prepare hours before the storm arrives.",
        ],
        related: &["space", "telescopes", "oceans"],
    },
    Article {
        id: "corals",
        title: "Coral reefs",
        subtitle: "Animal cities built from limestone and sunlight",
        art: ArtSpec { shape: 4, c1: 0x000F_5C6B, c2: 0x00FF_7A93, c3: 0x00F0_DFC0 },
        body: &[
            "Coral reefs are built by tiny animals that live in colonies and secrete limestone cups around themselves. Thousands of generations pile up over centuries to make a structure visible from space. A reef grows only where the water is warm, clear, shallow and moving, because the corals depend on light and on currents that bring food.",
            "A reef coral is an animal in partnership with algae. The algae live inside its cells, use sunlight to make sugar, and give most of it to the coral, which in return supplies shelter and nutrients. That is why reef water is so clear: the corals do not need to filter much, and they spend their energy on building rather than hunting.",
            "Heat breaks the partnership. When the water stays a degree or two too warm for weeks, corals expel their algae, turn white and begin to starve. Bleached corals can recover if the water cools quickly, but repeated events kill them. Ocean acidification adds a second problem by making the limestone skeleton harder to build.",
            "Reefs cover less than one percent of the sea floor but shelter roughly a quarter of all marine species. They protect coastlines from waves, supply fish and attract visitors, and their loss would be felt on land as well as in the water. Restoring a reef costs far more than protecting one in the first place.",
        ],
        related: &["oceans", "bees"],
    },
    Article {
        id: "telescopes",
        title: "Telescopes",
        subtitle: "Collecting light from the edge of the universe",
        art: ArtSpec { shape: 0, c1: 0x001A_1F3A, c2: 0x00B8_C4D6, c3: 0x00F2_C566 },
        body: &[
            "A telescope gathers light over a wide area and brings it to a focus, which makes faint things brighter and small things bigger. The bigger the opening, the more light is collected and the finer the detail that can be seen. That simple rule has driven four centuries of instrument building, from a spyglass to mirrors ten metres across.",
            "The first telescopes used lenses, which work well until the glass sags under its own weight and bends different colours by different amounts, blurring the image. Nearly all large telescopes now use mirrors, because a mirror can be supported from behind and polished to a shape accurate to a fraction of a wavelength of light.",
            "The atmosphere bends the light and smears the image, which is why stars twinkle. Putting a telescope above it helps, and so does adaptive optics: a deformable mirror changes shape hundreds of times a second to cancel the wobble, using a bright reference star or a laser spot to measure it.",
            "Visible light is only a small part of the spectrum. Radio telescopes collect metre-long waves with dishes or grids and combine their signals across continents to reach an effective aperture of thousands of kilometres. Others catch infrared, ultraviolet, X-rays and neutrinos, each with a detector adapted to that wavelength.",
        ],
        related: &["space", "chips", "aurora"],
    },
];

pub const ARTICLE_COUNT: usize = 10;

/// Every article, in display order.
pub fn all() -> &'static [Article] {
    &ARTICLES
}

/// Index of the article with this slug id, if it exists.
pub fn find(id: &str) -> Option<usize> {
    let needle = id.as_bytes();
    ARTICLES.iter().position(|a| a.id.as_bytes() == needle)
}