// The example files on the start page, so a visitor can see Regrex at work
// without a file of their own. Each one finishes in a few seconds (a slow
// one says so) and says what Regrex should find in it. The files are in
// public/examples; the physics ones are 300-row samples of the AI Feynman
// tables (PMLB), and the real ones are public datasets, unchanged except for picking columns or rows.

export interface Example {
  /** File in public/examples. */
  file: string;
  /** A second file matched with the first one. */
  with?: string;
  title: string;
  /** What Regrex finds, in one line. */
  finds: string;
  /** Where the data comes from. */
  source: string;
  /** Takes about 20 seconds instead of a few. */
  slow?: boolean;
  /** Advanced settings the example needs, such as a tolerance for measured data. */
  advanced?: { min_match?: number; rel_tolerance?: number };
}

export interface ExampleGroup {
  title: string;
  examples: Example[];
}

export const EXAMPLES: ExampleGroup[] = [
  {
    title: "Real public data",
    examples: [
      {
        file: "film_ratings.csv",
        title: "Film ratings, 146 films",
        finds: "Six columns rescaled to 0–5 stars, and the gap between shown and real Fandango stars",
        source: "FiveThirtyEight, fandango (CC BY 4.0)",
        slow: true,
      },
      {
        file: "women_in_stem.csv",
        title: "Women in STEM majors",
        finds: "Total = Men + Women, and ShareWomen = Women / Total",
        source: "FiveThirtyEight, college-majors (CC BY 4.0)",
      },
      {
        file: "diamonds.csv",
        title: "500 diamonds",
        finds: "z = depth × (x + y) / 200, within the rounding of the file",
        source: "ggplot2 diamonds sample",
        slow: true,
      },
      {
        file: "solar_planets.csv",
        title: "Planets of the Solar System",
        finds: "distance from the Sun = (perihelion + aphelion) / 2, on all 9 planets",
        source: "NASA planetary fact sheet (devstronomy/nasa-data-scraper)",
      },
      {
        file: "covid_countries.csv",
        title: "COVID-19 by country",
        finds: "deaths per million = cases per million × deaths / cases, within the rounding of the file",
        source: "Our World in Data, CC BY 4.0",
      },
      {
        file: "exoplanets.csv",
        title: "2,519 exoplanets",
        finds: "Kepler's third law, period = 366.5 × a^1.5 / √M, on 90 % of planets despite catalogue errors (5 % tolerance)",
        source: "Open Exoplanet Catalogue (MIT)",
        advanced: { min_match: 80, rel_tolerance: 5e-2 },
      },
      {
        file: "titanic.csv",
        title: "Titanic passengers",
        finds: "pclass is set by class (First = 1 …), and embarked goes with embark_town",
        source: "seaborn titanic dataset",
      },
      {
        file: "tips.csv",
        title: "Restaurant tips",
        finds: "No formula: no column is computed from the others, and Regrex says so, with the trends between them",
        source: "seaborn tips dataset",
      },
    ],
  },
  {
    title: "Made-up business tables",
    examples: [
      {
        file: "invoices.csv",
        title: "60 invoices",
        finds: "subtotal = price × quantity, VAT at 21 %, and two rows with mistakes",
        source: "Made up for Regrex",
      },
      {
        file: "tax_change.csv",
        title: "A VAT rate that changes",
        finds: "vat = 0.21 × net, and 0.1 × net from 2023 on",
        source: "Made up for Regrex",
      },
      {
        file: "trains.csv",
        title: "Train timetable",
        finds: "delay from two times, and speed from distance and travel time",
        source: "Made up for Regrex",
      },
      {
        file: "two_rules.csv",
        title: "Two rules mixed",
        finds: "No formula: one holds on 60 % of the rows, shown as a near miss",
        source: "Made up for Regrex",
      },
    ],
  },
  {
    title: "Physics laws, generated from the formula",
    examples: [
      {
        file: "potential_energy.csv",
        title: "Potential energy",
        finds: "target = m × g × z",
        source: "AI Feynman I.14.3 (PMLB)",
      },
      {
        file: "coulomb_field.csv",
        title: "Electric field of a charge",
        finds: "target = q1 / (4π · epsilon · r²)",
        source: "AI Feynman I.12.4 (PMLB)",
      },
      {
        file: "angular_momentum.csv",
        title: "Quantised angular momentum",
        finds: "target = n × h / (2π)",
        source: "AI Feynman III.12.43 (PMLB)",
      },
      {
        file: "gas_energy.csv",
        title: "Energy of an ideal gas",
        finds: "target = 3/2 × pr × V",
        source: "AI Feynman I.39.1 (PMLB)",
      },
      {
        file: "normal_curve.csv",
        title: "Normal distribution",
        finds: "target = exp(−theta²/2) / √(2π)",
        source: "AI Feynman I.6.2a (PMLB)",
      },
    ],
  },
];
