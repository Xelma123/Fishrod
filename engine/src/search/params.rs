//! The numbers the search goes by: margins, reductions and bonuses.
//!
//! They stand together in one table so that they can be tuned together. In
//! a normal build they are constants, which cost nothing. With the `tune`
//! feature every search state carries its own copy, so that two sets can
//! play each other (see `crate::tune`).

/// Defines `Params` from one line per number: its name, its value, and for
/// tuning the range it may take and how large a change is worth trying. A
/// technique under test gets a line among the switches (`name = false,`),
/// which turns it on for one side of the tuning games.
macro_rules! parameters {
    (
        numbers {
            $($(#[$doc:meta])* $name:ident = $value:literal, $min:literal ..= $max:literal, $step:literal;)*
        }
        switches { $($switch:ident = $on:literal,)* }
    ) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) struct Params {
            $($(#[$doc])* pub(crate) $name: i32,)*
            $(pub(crate) $switch: bool,)*
        }

        impl Params {
            pub(crate) const DEFAULT: Params = Params { $($name: $value,)* $($switch: $on,)* };
        }

        /// Techniques that can be turned on and off, to find out what each
        /// one is worth.
        #[cfg(feature = "tune")]
        pub(crate) const SWITCHES: &[Switch] = &[$(Switch {
            name: stringify!($switch),
            field: |params| &mut params.$switch,
        },)*];

        /// Every parameter, for tuning.
        #[cfg(feature = "tune")]
        pub(crate) const TUNABLE: &[Tunable] = &[$(Tunable {
            name: stringify!($name),
            min: $min,
            max: $max,
            step: $step,
            field: |params| &mut params.$name,
        },)*];
    };
}

/// How one parameter may be tuned.
#[cfg(feature = "tune")]
pub(crate) struct Tunable {
    pub(crate) name: &'static str,
    pub(crate) min: i32,
    pub(crate) max: i32,
    pub(crate) step: i32,
    pub(crate) field: fn(&mut Params) -> &mut i32,
}

/// A technique that can be turned on and off.
#[cfg(feature = "tune")]
pub(crate) struct Switch {
    pub(crate) name: &'static str,
    pub(crate) field: fn(&mut Params) -> &mut bool,
}

parameters! {
    numbers {
        /// Reverse futility pruning: how far above beta the evaluation must be,
        /// in centipawns per ply left.
        rfp_margin = 96, 30..=150, 8;

        /// Null move pruning: the reduction in 1024ths of a ply, a base and an
        /// amount per ply left.
        nmp_base = 3072, 1800..=5200, 200;
        nmp_depth = 256, 80..=560, 28;

        /// Late move pruning: how many moves are searched, in 16ths, a base and
        /// a factor of the squared depth.
        lmp_base = 48, 0..=130, 8;
        lmp_factor = 16, 5..=40, 2;

        /// Futility pruning: a quiet move must bring the evaluation within this
        /// many centipawns of alpha, a base and an amount per ply left.
        futility_base = 36, 0..=250, 15;
        futility_margin = 109, 40..=200, 10;

        /// Exchange pruning: how many centipawns per ply left a quiet move and a
        /// capture may lose.
        see_quiet = 45, 15..=140, 8;
        see_capture = 99, 30..=200, 10;

        /// Late move reductions, in 1024ths of a ply: a base, a factor of the
        /// logarithms of depth and move number, and adjustments.
        lmr_base = 602, 0..=1700, 90;
        lmr_factor = 499, 250..=700, 25;
        lmr_pv = 896, 0..=2300, 130;

        /// One ply less for this much history.
        lmr_history = 11491, 4000..=20000, 900;

        /// Singular extensions: how much worse the other moves must be, in
        /// 16ths of a centipawn per ply left, and for a double extension how
        /// many centipawns more.
        singular_margin = 8, 8..=80, 5;
        double_extension = 16, 4..=50, 4;

        /// Quiescence: a capture must bring the evaluation within this many
        /// centipawns of alpha, counting its victim.
        qs_futility = 141, 40..=300, 16;

        /// The history bonus for a cutoff, per squared ply, and its limit; the
        /// same for the penalty of the moves tried before it.
        bonus_scale = 11, 4..=40, 2;
        bonus_max = 1981, 800..=4096, 180;
        malus_scale = 19, 4..=40, 2;
        malus_max = 2673, 800..=4096, 180;

        /// What the evaluation's correction learns from one search, in 128ths
        /// of a centipawn per centipawn of error and 16 plies of depth.
        correction_rate = 22, 2..=30, 2;

        /// Aspiration windows: centipawns either side of the previous score.
        aspiration = 24, 6..=45, 3;
    }
    switches {}
}
