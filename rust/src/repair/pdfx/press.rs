//! What a printing press makes of a colour: its inks, by its profile. Greys are printed in black alone, and no more ink is
//! put down than is allowed.

use lcms2::{CIExyY, ColorSpaceSignature, Flags, GlobalContext, Intent, PixelFormat, Pod, Profile, Transform};

use crate::common::lab::Lab;

/// Cyan, magenta, yellow and black, each from 0 to 1.
pub(crate) type Inks = [f64; 4];

/// A colour on its way to the press: its own inks, or how it looks, the lightest being white and the darkest black.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Colour {
    Inks(Inks),
    Lab(Lab),
}

/// Colours as a profile describes them.
pub(crate) enum Device {
    One(Transform<[f64; 1], Lab>),
    Three(Transform<[f64; 3], Lab>),
    Four(Transform<Inks, Lab>),
}

fn lab() -> Option<Profile> {
    let white = CIExyY {
        x: 0.3457,
        y: 0.3585,
        Y: 1.0,
    };
    Profile::new_lab4_context(GlobalContext::new(), &white).ok()
}

/// From one profile to another: colours as they are beside each one's white, dark ones as they are beside its black.
fn between<From: Pod, To: Pod>(
    (from, given): (&Profile, PixelFormat),
    (to, wanted): (&Profile, PixelFormat),
) -> Option<Transform<From, To>> {
    let flags = Flags::BLACKPOINT_COMPENSATION;
    Transform::new_flags(from, given, to, wanted, Intent::RelativeColorimetric, flags).ok()
}

impl Device {
    /// `None` for a profile that is none, or of another kind of colours than grey, RGB and CMYK.
    pub(crate) fn of(profile: &[u8]) -> Option<Self> {
        Self::read(&Profile::new_icc(profile).ok()?)
    }

    pub(crate) fn srgb() -> Option<Self> {
        Self::read(&Profile::new_srgb())
    }

    fn read(profile: &Profile) -> Option<Self> {
        lab().and_then(|lab| {
            let to = (&lab, PixelFormat::Lab_DBL);
            match profile.color_space() {
                ColorSpaceSignature::GrayData => between((profile, PixelFormat::GRAY_DBL), to).map(Self::One),
                ColorSpaceSignature::RgbData => between((profile, PixelFormat::RGB_DBL), to).map(Self::Three),
                ColorSpaceSignature::CmykData => between((profile, PixelFormat::CMYK_DBL), to).map(Self::Four),
                _ => None,
            }
        })
    }

    pub(crate) fn components(&self) -> usize {
        match self {
            Self::One(_) => 1,
            Self::Three(_) => 3,
            Self::Four(_) => 4,
        }
    }

    /// How a colour of as many components looks.
    pub(crate) fn lab(&self, parts: &[f64]) -> Lab {
        let mut out = [[0.0; 3]];
        match self {
            Self::One(to) => to.transform_pixels(&[<[f64; 1]>::try_from(parts).unwrap_or_default()], &mut out),
            Self::Three(to) => to.transform_pixels(&[<[f64; 3]>::try_from(parts).unwrap_or_default()], &mut out),
            Self::Four(to) => {
                let inks = Inks::try_from(parts).unwrap_or_default();
                to.transform_pixels(&[inks.map(|part| part * 100.0)], &mut out);
                // Black ink alone is meant to be grey, whatever tint it has.
                if is_black(&inks) {
                    let [[lightness, ..]] = out;
                    return [lightness, 0.0, 0.0];
                }
            }
        }
        let [lab] = out;
        lab
    }
}

/// Whether there is black in it alone.
pub(crate) fn is_black(inks: &Inks) -> bool {
    matches!(inks, [cyan, magenta, yellow, _] if *cyan == 0.0 && *magenta == 0.0 && *yellow == 0.0)
}

/// Whether nobody would call it a colour: a grey, or the dark one that black ink is when it is turned into RGB.
fn is_grey([lightness, a, b]: Lab) -> bool {
    let chroma = a.hypot(b);
    chroma < 1.0 || lightness < 20.0 && chroma < 3.0
}

/// How many steps of black its lightness is known at.
const STEPS: u8 = 100;
/// The share of ink kept free below a limit, as samples are rounded.
const SPARE: f64 = 0.01;

/// A press, by the profile of its printing condition.
pub(crate) struct Press {
    from: Transform<Lab, Inks>,
    to: Device,
    /// How light black ink is at each step, the darkest being 0 and the paper 100.
    black: Vec<f64>,
    /// What a screen shows, and how that looks.
    screen: Transform<Lab, [f64; 3]>,
    shown: Device,
    /// Whether everything is printed in black.
    pub(crate) grey: bool,
    /// The most ink there may be at a place, 1 for a full layer of one.
    pub(crate) limit: Option<f64>,
}

impl Press {
    /// `None` when `profile` is of no CMYK press.
    pub(crate) fn new(profile: &[u8], grey: bool, limit: Option<f64>) -> Option<Self> {
        let press = Profile::new_icc(profile).ok()?;
        let from = lab().and_then(|lab| between((&lab, PixelFormat::Lab_DBL), (&press, PixelFormat::CMYK_DBL)));
        let to = Device::of(profile).filter(|to| to.components() == 4);
        let srgb = Profile::new_srgb();
        let screen = lab().and_then(|lab| between((&lab, PixelFormat::Lab_DBL), (&srgb, PixelFormat::RGB_DBL)));
        let screen = screen.zip(Device::read(&srgb));
        let ((from, to), (screen, shown)) = from.zip(to).zip(screen)?;
        let of = |step: u8| {
            let [lightness, ..] = to.lab(&[0.0, 0.0, 0.0, f64::from(step) / f64::from(STEPS)]);
            lightness
        };
        let (paper, ink) = (of(0), of(STEPS));
        let black = (0..=STEPS)
            .map(|step| (of(step) - ink) / (paper - ink) * 100.0)
            .collect();
        Some(Self {
            from,
            to,
            black,
            screen,
            shown,
            grey,
            limit: limit.map(|limit| limit - SPARE),
        })
    }

    /// Black ink of a lightness.
    fn black(&self, lightness: f64) -> Inks {
        let steps = self.black.iter().zip(self.black.iter().skip(1));
        let mut within = (0..STEPS).zip(steps).filter(|(_, (_, darker))| **darker <= lightness);
        let ink = within.next().map_or(1.0, |(step, (lighter, darker))| {
            let share = ((lighter - lightness) / (lighter - darker)).clamp(0.0, 1.0);
            (f64::from(step) + share) / f64::from(STEPS)
        });
        [0.0, 0.0, 0.0, ink]
    }

    /// How a screen shows these inks, as what it lacks of red, green and blue. Black ink alone is as light as the grey it
    /// is printed for.
    fn on_screen(&self, inks: &Inks) -> Inks {
        let lab = if is_black(inks) {
            let at = inks[3].clamp(0.0, 1.0) * f64::from(STEPS);
            let mut steps = (0..STEPS).zip(self.black.iter().zip(self.black.iter().skip(1)));
            let within = steps.find(|(step, _)| at <= f64::from(step + 1));
            let lightness = within.map_or(0.0, |(step, (lighter, darker))| {
                lighter + (darker - lighter) * (at - f64::from(step))
            });
            [lightness, 0.0, 0.0]
        } else {
            self.to.lab(inks)
        };
        let mut out = [[0.0; 3]];
        self.screen.transform_pixels(&[lab], &mut out);
        let [[red, green, blue]] = out;
        [1.0 - red, 1.0 - green, 1.0 - blue, 0.0].map(|part| part.clamp(0.0, 1.0))
    }

    /// Whether `colour` is printed in black alone.
    pub(crate) fn is_grey(&self, colour: &Colour) -> bool {
        self.grey
            || match colour {
                Colour::Inks(inks) => is_black(inks),
                Colour::Lab(lab) => is_grey(*lab),
            }
    }

    /// The inks for `colour`; a grey is black alone when `pure`, which it is not among other colours, where that would
    /// show.
    pub(crate) fn inks(&self, colour: &Colour, pure: bool) -> Inks {
        let inks = match colour {
            Colour::Inks(inks) if self.grey && !is_black(inks) => {
                let [lightness, ..] = self.to.lab(inks);
                self.black(lightness)
            }
            Colour::Inks(inks) => *inks,
            // White is the paper itself.
            Colour::Lab(lab @ [lightness, ..]) if *lightness > 99.5 && is_grey(*lab) => [0.0; 4],
            Colour::Lab(lab @ [lightness, ..]) if self.grey || pure && is_grey(*lab) => self.black(*lightness),
            Colour::Lab(lab) => {
                let mut out = [[0.0; 4]];
                self.from.transform_pixels(&[*lab], &mut out);
                let [inks] = out;
                inks.map(|part| (part / 100.0).clamp(0.0, 1.0))
            }
        };
        self.within(inks)
    }

    /// Whether `inks` are within the limit.
    #[expect(clippy::float_cmp, reason = "those that are, are given back as they are")]
    pub(crate) fn allows(&self, inks: Inks) -> bool {
        self.within(inks) == inks
    }

    /// `inks` within the limit: black takes the place of as much of the others as looks most like it.
    pub(crate) fn within(&self, inks: Inks) -> Inks {
        const TRIES: u8 = 50;
        let [cyan, magenta, yellow, black] = inks;
        let coloured = cyan + magenta + yellow;
        let Some(limit) = self.limit.filter(|limit| coloured + black > *limit) else {
            return inks;
        };
        let wanted = self.to.lab(&inks);
        let tries = (0..=TRIES).map(|step| {
            let black = black + (1.0 - black) * f64::from(step) / f64::from(TRIES);
            let share = ((limit - black) / coloured).clamp(0.0, 1.0);
            [cyan * share, magenta * share, yellow * share, black]
        });
        let off = |inks: &Inks| {
            let lab = self.to.lab(inks);
            lab.iter().zip(wanted).map(|(is, was)| (is - was).powi(2)).sum::<f64>()
        };
        tries.min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(inks)
    }
}

/// What colours are put on: the plates of a press, or, of a file whose colours are there, one picture of each of two
/// kinds that a renderer of RGB can make. Light is what ink is not, and as RGB blends its light, CMYK does what it has
/// no ink of (ISO 32000-2, 11.3.5.2), so those pictures hold the very inks transparency makes.
pub(crate) enum Target<'a> {
    Press(&'a Press),
    /// Cyan, magenta and yellow, as what they leave of red, green and blue.
    Colours,
    /// Black, as grey.
    Black,
    /// All inks of a press as a screen shows them, for what blends in RGB.
    Screen(&'a Press),
}

impl Target<'_> {
    pub(crate) fn is_press(&self) -> bool {
        matches!(self, Self::Press(_))
    }

    /// Whether everything on it is one component.
    pub(crate) fn is_single(&self) -> bool {
        matches!(self, Self::Black | Self::Press(Press { grey: true, .. }))
    }

    /// Whether it is made of the light that inks leave.
    pub(crate) fn is_light(&self) -> bool {
        matches!(self, Self::Colours | Self::Screen(_))
    }

    /// Whether CMYK may stay what it is, whatever the inks of a colour.
    pub(crate) fn takes_inks(&self) -> bool {
        matches!(
            self,
            Self::Press(Press {
                grey: false,
                limit: None,
                ..
            })
        )
    }

    /// Whether `inks` are on it as they are.
    pub(crate) fn holds(&self, inks: Inks) -> bool {
        matches!(self, Self::Press(press) if !press.grey && press.allows(inks))
    }

    pub(crate) fn is_grey(&self, colour: &Colour) -> bool {
        match self {
            Self::Press(press) => press.is_grey(colour),
            Self::Colours | Self::Screen(_) => false,
            Self::Black => true,
        }
    }

    pub(crate) fn inks(&self, colour: &Colour, pure: bool) -> Inks {
        match (self, colour) {
            (Self::Press(press), _) => press.inks(colour, pure),
            (Self::Screen(press), _) => press.on_screen(&press.inks(colour, pure)),
            (_, Colour::Inks(inks)) => *inks,
            (_, Colour::Lab([lightness, ..])) => [0.0, 0.0, 0.0, 1.0 - lightness / 100.0],
        }
    }

    /// The colour space of what is on it, all of that being greys or not.
    pub(crate) fn device(&self, grey: bool) -> &'static [u8] {
        match self {
            _ if grey || self.is_single() => b"DeviceGray",
            _ if self.is_light() => b"DeviceRGB",
            _ => b"DeviceCMYK",
        }
    }

    /// The components of a colour in that space.
    pub(crate) fn parts(&self, inks: &Inks, grey: bool) -> Vec<f64> {
        let [cyan, magenta, yellow, black] = inks;
        match self.device(grey) {
            b"DeviceGray" => vec![1.0 - black],
            b"DeviceRGB" => vec![1.0 - cyan, 1.0 - magenta, 1.0 - yellow],
            _ => inks.to_vec(),
        }
    }
}

/// The inks for the colours of an image, known at the points of a grid and mixed between them.
pub(crate) struct Grid {
    inputs: usize,
    side: u8,
    points: Vec<[f32; 4]>,
}

impl Grid {
    /// `None` when `inks` knows none for a colour.
    pub(crate) fn new(inputs: usize, inks: impl Fn(&[f64]) -> Option<Inks>) -> Option<Self> {
        let side: u8 = if inputs > 3 { 17 } else { 33 };
        let mut colour = vec![0_u8; inputs];
        let mut points = Vec::new();
        loop {
            let parts: Vec<f64> = colour.iter().map(|at| f64::from(*at) / f64::from(side - 1)).collect();
            #[expect(clippy::cast_possible_truncation, reason = "for samples of 8 bits")]
            points.push(inks(&parts)?.map(|part| part as f32));
            // The next point, the first component moving fastest.
            let Some(at) = colour.iter().position(|at| at + 1 < side) else {
                return Some(Self { inputs, side, points });
            };
            for (part, own) in colour.iter_mut().enumerate().take(at + 1) {
                *own = if part == at { *own + 1 } else { 0 };
            }
        }
    }

    pub(crate) fn at(&self, pixel: &[u8]) -> [u8; 4] {
        let mut corners = [(0_usize, 0.0_f32); 16];
        corners[0] = (0, 1.0);
        let mut count = 1;
        let mut stride = 1;
        for part in pixel.iter().take(self.inputs) {
            let place = u16::from(*part) * u16::from(self.side - 1);
            let (below, share) = (usize::from(place / 255), f32::from(place % 255) / 255.0);
            let (own, next) = corners.split_at_mut(count);
            for ((at, weight), next) in own.iter_mut().zip(next) {
                *at += below * stride;
                *next = (*at + stride, *weight * share);
                *weight *= 1.0 - share;
            }
            count *= 2;
            stride *= usize::from(self.side);
        }
        let mut inks = [0.0_f32; 4];
        for (at, weight) in corners.iter().take(count).filter(|(_, weight)| *weight > 0.0) {
            for (sum, part) in inks.iter_mut().zip(self.points.get(*at).copied().unwrap_or_default()) {
                *sum += part * weight;
            }
        }
        inks.map(|part| byte(f64::from(part)))
    }
}

/// Between the inks of a press and what a screen shows of them, by samples of 8 bits. What is shown is what is lacking of
/// red, green and blue, and nothing.
pub(crate) struct Screen {
    shown: Grid,
    printed: Grid,
    /// Both for each step of black ink, and of grey.
    blacks: Vec<[u8; 4]>,
    greys: Vec<[u8; 4]>,
}

impl Screen {
    pub(crate) fn new(press: &Press) -> Option<Self> {
        let printed = |lacks: [f64; 3], pure| {
            let lab = press.shown.lab(&lacks.map(|part| 1.0 - part));
            press.inks(&Colour::Lab(lab), pure)
        };
        let steps = || (0..=u8::MAX).map(|step| f64::from(step) / 255.0);
        let shown = Grid::new(4, |inks| Inks::try_from(inks).ok().map(|inks| press.on_screen(&inks)));
        let colours = Grid::new(3, |lacks| lacks.try_into().ok().map(|lacks| printed(lacks, false)));
        shown.zip(colours).map(|(shown, colours)| Self {
            shown,
            printed: colours,
            blacks: steps()
                .map(|step| press.on_screen(&[0.0, 0.0, 0.0, step]).map(byte))
                .collect(),
            greys: steps().map(|step| printed([step; 3], true).map(byte)).collect(),
        })
    }

    pub(crate) fn shown(&self, inks: [u8; 4]) -> [u8; 4] {
        match inks {
            [0, 0, 0, black] => self.blacks.get(usize::from(black)).copied().unwrap_or_default(),
            _ => self.shown.at(&inks),
        }
    }

    pub(crate) fn printed(&self, lacks: [u8; 4]) -> [u8; 4] {
        let [red, green, blue, _] = lacks;
        if red.max(green).max(blue) - red.min(green).min(blue) <= 1 {
            return self.greys.get(usize::from(green)).copied().unwrap_or_default();
        }
        self.printed.at(&[red, green, blue])
    }
}

/// A share as a sample of 8 bits.
pub(crate) fn byte(share: f64) -> u8 {
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "kept in range")]
    let byte = (share * 255.0).round().clamp(0.0, 255.0) as u8;
    byte
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repair::testing::press;

    fn near(is: Inks, wanted: Inks) -> bool {
        is.iter().zip(wanted).all(|(is, wanted)| (is - wanted).abs() < 0.02)
    }

    #[test]
    fn greys_are_black_alone() {
        let own = Press::new(&press(), false, None).unwrap();
        let of = |lab: Lab, pure| own.inks(&Colour::Lab(lab), pure);
        assert!(near(of([0.0, 0.0, 0.0], true), [0.0, 0.0, 0.0, 1.0]));
        assert!(near(of([100.0, 0.0, 0.0], true), [0.0; 4]));
        assert_eq!(of([99.8, 0.1, 0.1], false), [0.0; 4]);
        // What black ink itself is as RGB, though not quite grey.
        assert!(is_black(&of([10.0, 1.5, 1.5], true)));
        assert!(is_black(&of([50.0, 0.0, 0.0], true)) && !is_black(&of([50.0, 0.0, 0.0], false)));
        assert!(!is_black(&of([50.0, 3.0, 0.0], true)));
        // As light as it was, the ink being the darkest and the paper the lightest there is.
        let light = |inks: Inks| own.to.lab(&inks)[0];
        let (paper, ink) = (light([0.0; 4]), light([0.0, 0.0, 0.0, 1.0]));
        let middle = light(of([50.0, 0.0, 0.0], true));
        assert!(
            (middle - f64::midpoint(paper, ink)).abs() < 1.0,
            "{ink} {middle} {paper}"
        );
        // Inks of the press stay as they are.
        assert!(near(
            own.inks(&Colour::Inks([0.1, 0.2, 0.3, 0.4]), true),
            [0.1, 0.2, 0.3, 0.4]
        ));
        let grey = Press::new(&press(), true, None).unwrap();
        for colour in [Colour::Inks([0.1, 0.9, 0.3, 0.0]), Colour::Lab([40.0, 60.0, 9.0])] {
            assert!(grey.is_grey(&colour) && is_black(&grey.inks(&colour, false)));
        }
        assert!(near(
            grey.inks(&Colour::Inks([0.0, 0.0, 0.0, 0.3]), false),
            [0.0, 0.0, 0.0, 0.3]
        ));
        assert!(Press::new(b"none", false, None).is_none());
        let rgb = Profile::new_srgb().icc().unwrap();
        assert!(Press::new(&rgb, false, None).is_none());
        assert!(Device::of(&lab().unwrap().icc().unwrap()).is_none());
        // Without a press a colour that is no ink counts by how light it is.
        assert!(near(
            Target::Black.inks(&Colour::Lab([40.0, 9.0, 9.0]), true),
            [0.0, 0.0, 0.0, 0.6]
        ));
    }

    #[test]
    fn black_takes_the_place_of_what_is_too_much() {
        let own = Press::new(&press(), false, Some(2.4)).unwrap();
        let sum = |inks: Inks| inks.iter().sum::<f64>();
        for inks in [
            [1.0; 4],
            [1.0, 1.0, 1.0, 0.0],
            [0.9, 0.7, 0.8, 0.3],
            [1.0, 1.0, 0.45, 0.0],
        ] {
            let less = own.within(inks);
            assert!(sum(less) <= 2.4 && less[3] >= inks[3], "{inks:?} {less:?}");
            let (is, was) = (own.to.lab(&less), own.to.lab(&inks));
            let off = is.iter().zip(was).map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt();
            assert!(off < 12.0, "{inks:?} {less:?}: {off}");
        }
        assert!(near(own.within([0.6, 0.6, 0.6, 0.5]), [0.6, 0.6, 0.6, 0.5]));
    }

    #[test]
    fn a_grid_knows_what_is_between_its_points() {
        let grid = Grid::new(3, |parts| Some([parts[0], parts[1], parts[2], parts[0] * 0.5])).unwrap();
        for pixel in [[0, 0, 0], [255, 255, 255], [1, 100, 254], [77, 3, 200]] {
            let [cyan, magenta, yellow, black] = grid.at(&pixel);
            assert_eq!([cyan, magenta, yellow], pixel);
            assert!(black.abs_diff(pixel[0] / 2) <= 1);
        }
        let four = Grid::new(4, |parts| Some([parts[3], parts[2], parts[1], parts[0]])).unwrap();
        assert_eq!(four.at(&[9, 99, 199, 255]), [255, 199, 99, 9]);
        assert!(Grid::new(3, |_| None).is_none());
    }
}
