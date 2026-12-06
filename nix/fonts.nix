# Oswald (headings) and Inter (body) for the back office, emails and PDFs, and Baloo 2
# (headings) and Figtree (body) for the shop (ADR 0064). All SIL OFL 1.1, as variable woff2
# files. apps/server/src/assets.rs embeds them into the server binary. Typst cannot read
# woff2, so the PDFs (crates/production) embed the TTF files: static Inter Regular and
# Bold, and the variable Oswald.
{
  runCommand,
  fetchurl,
  inter,
  woff2,
  harfbuzz,
}:
let
  # The google/fonts commit that nixpkgs' google-fonts package pins.
  googleFonts = "https://raw.githubusercontent.com/google/fonts/5174b3333331c966c38f4355d50b03ca1c1df2f9/ofl";
  oswald = fetchurl {
    name = "Oswald-wght.ttf";
    url = "${googleFonts}/oswald/Oswald%5Bwght%5D.ttf";
    hash = "sha256-WzjCRuJVoS9XEtZA1WvM7QRyRm/GiYPS0EEOwEV8KBc=";
  };
  oswaldLicence = fetchurl {
    url = "${googleFonts}/oswald/OFL.txt";
    hash = "sha256-D9cxqQS3KaTgLq9ejr0GeD7dmr5ADoiCdgFgIwZ1tlI=";
  };
  baloo = fetchurl {
    name = "Baloo2-wght.ttf";
    url = "${googleFonts}/baloo2/Baloo2%5Bwght%5D.ttf";
    hash = "sha256-1HpoUlSAWbHbSaExnQbUmdVGw/oiN8+e7pxDyKuwJcI=";
  };
  balooLicence = fetchurl {
    url = "${googleFonts}/baloo2/OFL.txt";
    hash = "sha256-rQmwXci8Z4ydr3xMX37x9V5XJhJ/QzCy6Y5Aud/8uGA=";
  };
  figtree = fetchurl {
    name = "Figtree-wght.ttf";
    url = "${googleFonts}/figtree/Figtree%5Bwght%5D.ttf";
    hash = "sha256-Jq09ubMf993mepH/UV0CLS9JXNUGWQaZzyZPC/5vtxQ=";
  };
  figtreeLicence = fetchurl {
    url = "${googleFonts}/figtree/OFL.txt";
    hash = "sha256-FA03Iz5/POcxN5i++pYAiTvM6vQaVfoPpa1S9/ZXomg=";
  };
  # Baloo 2 also covers Devanagari, which makes it 180 kB as woff2. The shop is Dutch:
  # Basic Latin, Latin-1, the oe ligatures, dashes, quotes, bullet, ellipsis, euro, minus.
  latin = "U+0020-007E,U+00A0-00FF,U+0131,U+0152-0153,U+2013-2014,U+2018-201A,U+201C-201E,U+2022,U+2026,U+20AC,U+2212";
in
runCommand "bvw-fonts"
  {
    nativeBuildInputs = [
      woff2
      harfbuzz
    ];
  }
  ''
    mkdir -p $out work
    cp ${inter.src}/web/InterVariable.woff2 $out/inter.woff2
    cp ${inter.src}/LICENSE.txt $out/inter-OFL.txt
    cp ${oswald} work/oswald.ttf
    woff2_compress work/oswald.ttf
    cp work/oswald.woff2 $out/oswald.woff2
    cp ${oswaldLicence} $out/oswald-OFL.txt
    hb-subset ${baloo} --unicodes="${latin}" --output-file=work/baloo2.ttf
    woff2_compress work/baloo2.ttf
    cp work/baloo2.woff2 $out/baloo2.woff2
    cp ${balooLicence} $out/baloo2-OFL.txt
    cp ${figtree} work/figtree.ttf
    woff2_compress work/figtree.ttf
    cp work/figtree.woff2 $out/figtree.woff2
    cp ${figtreeLicence} $out/figtree-OFL.txt
    cp ${inter.src}/extras/ttf/Inter-Regular.ttf $out/inter-regular.ttf
    cp ${inter.src}/extras/ttf/Inter-Bold.ttf $out/inter-bold.ttf
    cp ${oswald} $out/oswald.ttf
  ''
