use std::io::Cursor;

use axum::extract::{DefaultBodyLimit, Multipart};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::IntoResponse;
use catalog::showcase::{self, Crop, Kind};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use tokio::sync::Semaphore;

use super::*;

const MAX_BYTES: usize = 12 * 1024 * 1024;
static DECODERS: Semaphore = Semaphore::const_new(1);

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/staff/products/{id}/notes", post(notes))
        .route(
            "/staff/products/{id}/photos/{kind}",
            post(upload).layer(DefaultBodyLimit::max(MAX_BYTES + 65536)),
        )
        .route("/staff/products/{id}/photos/{kind}/crop", post(recrop))
        .route(
            "/staff/products/{id}/photos/{kind}/source/{revision}",
            get(source),
        )
        .route("/staff/products/{id}/photos/{kind}/remove", post(remove))
        .route("/staff/products/{id}/photos/{kind}/{size}", get(view))
}

struct Photos {
    small: Vec<u8>,
    large: Vec<u8>,
    source: Option<Vec<u8>>,
}

fn parse_crop(value: &str) -> Result<Crop, ()> {
    let mut parts = value.split(',');
    let mut next = || parts.next().and_then(|v| v.parse().ok()).ok_or(());
    let crop = Crop {
        x: next()?,
        y: next()?,
        width: next()?,
        height: next()?,
    };
    (parts.next().is_none() && crop.valid() && crop.width.max(crop.height) >= 2500)
        .then_some(crop)
        .ok_or(())
}

fn jpeg(photo: &DynamicImage) -> Result<Vec<u8>, ()> {
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 85)
        .encode_image(&photo.to_rgb8())
        .map_err(|_| ())?;
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Result<DynamicImage, ()> {
    if bytes.len() > MAX_BYTES {
        return Err(());
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| ())?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)
    ) {
        return Err(());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| ())?;
    let (width, height) = decoder.dimensions();
    if width.saturating_mul(height) > 25_000_000 || decoder.total_bytes() > 128 * 1024 * 1024 {
        return Err(());
    }
    let orientation = decoder.orientation().map_err(|_| ())?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| ())?;
    image.apply_orientation(orientation);
    if width.max(height) > 1600 {
        image = image.thumbnail(1600, 1600);
    }
    Ok(image)
}

fn bounds(start: i32, length: i32, pixels: u32) -> (u32, u32) {
    let scale = |v: i32| (v as u32 * pixels + 5000) / 10_000;
    let first = scale(start).min(pixels - 1);
    (first, (scale(start + length) - first).max(1))
}

fn variants(mut image: DynamicImage, crop: Crop, original: Vec<u8>) -> Result<Photos, ()> {
    let (large, source) = if crop == Crop::default() {
        (original, None)
    } else {
        let (x, width) = bounds(crop.x, crop.width, image.width());
        let (y, height) = bounds(crop.y, crop.height, image.height());
        image = image.crop_imm(x, y, width, height);
        (jpeg(&image)?, Some(original))
    };
    let small = if image.width().max(image.height()) > 640 {
        jpeg(&image.thumbnail(640, 640))?
    } else {
        large.clone()
    };
    Ok(Photos {
        small,
        large,
        source,
    })
}

fn prepare(bytes: &[u8], crop: Crop) -> Result<Photos, ()> {
    let image = decode(bytes)?;
    let original = jpeg(&image)?;
    variants(image, crop, original)
}

async fn process(job: impl FnOnce() -> Result<Photos, ()> + Send + 'static) -> Result<Photos, ()> {
    let permit = DECODERS.acquire().await.map_err(|_| ())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        job()
    })
    .await
    .map_err(|_| ())?
}

async fn read(mut multipart: Multipart, kind: Kind) -> Result<(Photos, Crop), ()> {
    let mut file = None;
    let mut crop = None;
    while let Some(field) = multipart.next_field().await.map_err(|_| ())? {
        match field.name() {
            Some("crop") if crop.is_none() && field.file_name().is_none() => {
                let bytes = field.bytes().await.map_err(|_| ())?;
                if bytes.len() > 23 {
                    return Err(());
                }
                crop = Some(parse_crop(std::str::from_utf8(&bytes).map_err(|_| ())?)?);
            }
            Some(name) if name == kind.slug() && file.is_none() => {
                file = Some(field.bytes().await.map_err(|_| ())?);
            }
            _ => return Err(()),
        }
    }
    let crop = crop.unwrap_or_default();
    let bytes = file.ok_or(())?;
    let photos = process(move || prepare(&bytes, crop)).await?;
    Ok((photos, crop))
}

fn showcase_redirect(headers: &HeaderMap, id: ProductId, query: &str) -> Response {
    let target = format!("{}?{query}", product_path(id));
    let current = headers
        .get("hx-current-url")
        .and_then(|value| value.to_str().ok())
        .and_then(|url| url.split('#').next()?.parse::<axum::http::Uri>().ok());
    // Navigating to a fragment in the current document would keep the old photo revision.
    if is_htmx(headers)
        && current
            .as_ref()
            .and_then(|uri| uri.path_and_query())
            .is_some_and(|path| path.as_str() == target)
    {
        return (StatusCode::OK, [("hx-refresh", "true")]).into_response();
    }
    redirect(headers, format!("{target}#showcase"))
}

async fn upload(
    State(state): State<AppState>,
    staff: Staff,
    Path((raw, kind)): Path<(String, String)>,
    headers: HeaderMap,
    multipart: Result<Multipart, axum::extract::multipart::MultipartRejection>,
) -> Response {
    let run: Outcome = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let id = load(&state, &raw).await?.id;
        let kind = Kind::parse(&kind).ok_or_else(|| not_found(&state))?;
        let data = match multipart {
            Ok(form) => read(form, kind).await,
            Err(_) => Err(()),
        };
        let Ok((data, crop)) = data else {
            return Ok(showcase_redirect(&headers, id, "photo_error=1"));
        };
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|err| fail(&state, &err))?;
        showcase::save_cropped_photo(
            &mut conn,
            id,
            kind,
            &data.large,
            &data.small,
            data.source.as_deref(),
            crop,
        )
        .await
        .map_err(|err| catalog_error(&state, &err))?;
        Ok(showcase_redirect(&headers, id, "opgeslagen=1"))
    }
    .await;
    run.unwrap_or_else(Rejection::into_response)
}

#[derive(Deserialize)]
struct CropForm {
    revision: i64,
    crop: String,
}

async fn recrop(
    State(state): State<AppState>,
    staff: Staff,
    Path((raw, kind)): Path<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<CropForm>,
) -> Response {
    let run: Outcome = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let id = load(&state, &raw).await?.id;
        let kind = Kind::parse(&kind).ok_or_else(|| not_found(&state))?;
        let refused = || showcase_redirect(&headers, id, "photo_error=1");
        let changed = || showcase_redirect(&headers, id, "photo_error=changed");
        let Ok(crop) = parse_crop(&form.crop) else {
            return Ok(refused());
        };
        let original = {
            let mut conn = state
                .pool
                .acquire()
                .await
                .map_err(|err| fail(&state, &err))?;
            match showcase::photo_source(&mut conn, id, kind, form.revision).await {
                Ok(bytes) => bytes,
                Err(catalog::Error::NotFound) => return Ok(changed()),
                Err(err) => return Err(catalog_error(&state, &err).into()),
            }
        };
        let Ok(photos) = process(move || variants(decode(&original)?, crop, original)).await else {
            return Ok(refused());
        };
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|err| fail(&state, &err))?;
        match showcase::recrop(
            &mut conn,
            id,
            kind,
            form.revision,
            &photos.large,
            &photos.small,
            crop,
        )
        .await
        {
            Ok(()) => Ok(showcase_redirect(&headers, id, "opgeslagen=1")),
            Err(catalog::Error::NotFound) => Ok(changed()),
            Err(err) => Err(catalog_error(&state, &err).into()),
        }
    }
    .await;
    run.unwrap_or_else(Rejection::into_response)
}

async fn source(
    State(state): State<AppState>,
    staff: Staff,
    Path((id, kind, revision)): Path<(i64, String, i64)>,
) -> Response {
    let run: Outcome = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let kind = Kind::parse(&kind).ok_or_else(|| not_found(&state))?;
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|err| fail(&state, &err))?;
        let image = showcase::photo_source(&mut conn, ProductId::new(id), kind, revision)
            .await
            .map_err(|err| catalog_error(&state, &err))?;
        Ok(private_jpeg(image))
    }
    .await;
    run.unwrap_or_else(Rejection::into_response)
}

fn private_jpeg(image: Vec<u8>) -> Response {
    (
        [
            (CONTENT_TYPE, "image/jpeg"),
            (CACHE_CONTROL, "private, no-store"),
        ],
        image,
    )
        .into_response()
}

async fn view(
    State(state): State<AppState>,
    staff: Staff,
    Path((id, kind, size)): Path<(i64, String, String)>,
) -> Response {
    let run: Outcome = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let kind = Kind::parse(&kind).ok_or_else(|| not_found(&state))?;
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|err| fail(&state, &err))?;
        let image = showcase::photo(&mut conn, ProductId::new(id), kind, &size)
            .await
            .map_err(|err| catalog_error(&state, &err))?;
        Ok(private_jpeg(image))
    }
    .await;
    run.unwrap_or_else(Rejection::into_response)
}

async fn remove(
    State(state): State<AppState>,
    staff: Staff,
    Path((id, kind)): Path<(i64, String)>,
    headers: HeaderMap,
) -> Response {
    let run: Outcome = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let kind = Kind::parse(&kind).ok_or_else(|| not_found(&state))?;
        let id = ProductId::new(id);
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|err| fail(&state, &err))?;
        showcase::remove_photo(&mut conn, id, kind)
            .await
            .map_err(|err| catalog_error(&state, &err))?;
        Ok(showcase_redirect(&headers, id, "opgeslagen=1"))
    }
    .await;
    run.unwrap_or_else(Rejection::into_response)
}

async fn notes(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    let run: Outcome = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let id = ProductId::new(id);
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|err| fail(&state, &err))?;
        match showcase::describe(&mut conn, id, fields.text("taste"), fields.text("texture")).await
        {
            Ok(()) => Ok(showcase_redirect(&headers, id, "opgeslagen=1")),
            Err(catalog::Error::Invalid(_)) => Ok(showcase_redirect(&headers, id, "notes_error=1")),
            Err(err) => Err(catalog_error(&state, &err).into()),
        }
    }
    .await;
    run.unwrap_or_else(Rejection::into_response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat};

    fn sample(format: ImageFormat) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        DynamicImage::new_rgb8(48, 24)
            .write_to(&mut bytes, format)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn f10_crop_requires_one_complete_rectangle_inside_the_photo() {
        assert_eq!(parse_crop("0,0,10000,10000"), Ok(Crop::default()));
        for bad in [
            "",
            "0,0,5000",
            "0,0,5000,5000,1",
            "0,0,0,10000",
            "0,0,2499,2499",
            "1,0,10000,5000",
            "0,-1,5000,5000",
            "0,0,5000,1.5",
            "0,2147483647,5000,100",
        ] {
            assert!(parse_crop(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn f4_crop_generates_both_sizes_from_the_selected_region() {
        let photo = image::RgbImage::from_fn(1600, 800, |x, _| {
            if x < 800 {
                image::Rgb([255, 0, 0])
            } else {
                image::Rgb([0, 0, 255])
            }
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        photo.write_to(&mut bytes, ImageFormat::Png).unwrap();
        let crop = parse_crop("5000,0,5000,10000").unwrap();
        let photos = prepare(bytes.get_ref(), crop).unwrap();
        let source = image::load_from_memory(photos.source.as_ref().unwrap()).unwrap();
        assert_eq!((source.width(), source.height()), (1600, 800));
        for (bytes, side) in [(&photos.small, 640), (&photos.large, 800)] {
            let image = image::load_from_memory(bytes).unwrap().to_rgb8();
            assert_eq!(image.dimensions(), (side, side));
            assert!(image.get_pixel(10, 10)[2] > 240);
        }
    }

    #[test]
    fn phone_photos_are_rotated_before_resizing_and_strip_metadata() {
        let jpeg = sample(ImageFormat::Jpeg);
        let mut rotated = jpeg[..2].to_vec();
        rotated.extend_from_slice(b"\xff\xe1\x00\x22Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0");
        rotated.extend_from_slice(&jpeg[2..]);
        let photos = prepare(&rotated, Crop::default()).unwrap();
        for bytes in [&photos.small, &photos.large] {
            let picture = image::load_from_memory(bytes).unwrap();
            assert_eq!((picture.width(), picture.height()), (24, 48));
            assert!(!bytes.windows(4).any(|s| s == b"Exif"));
        }
        let photos = prepare(&rotated, parse_crop("0,0,5000,10000").unwrap()).unwrap();
        let cropped = image::load_from_memory(&photos.large).unwrap();
        assert_eq!((cropped.width(), cropped.height()), (12, 48));
        assert!(!photos.source.unwrap().windows(4).any(|s| s == b"Exif"));
    }

    #[test]
    fn photos_use_actual_format_and_limit_input_and_output_dimensions() {
        let prepare = |bytes: &[u8]| super::prepare(bytes, Crop::default());
        for format in [ImageFormat::Png, ImageFormat::WebP, ImageFormat::Jpeg] {
            let photos = prepare(&sample(format)).unwrap();
            assert_eq!(
                image::guess_format(&photos.large).unwrap(),
                ImageFormat::Jpeg
            );
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        DynamicImage::new_rgb8(2048, 64)
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        let photos = prepare(bytes.get_ref()).unwrap();
        assert_eq!(
            image::load_from_memory(&photos.large).unwrap().width(),
            1600
        );
        assert_eq!(image::load_from_memory(&photos.small).unwrap().width(), 640);
        assert!(prepare(b"\xff\xd8\xffnot jpeg").is_err());
        assert!(prepare(b"\x00\x00\x00\x18ftypheic").is_err());
        assert!(prepare(&vec![0; MAX_BYTES + 1]).is_err());
        let mut bytes = std::io::Cursor::new(Vec::new());
        DynamicImage::new_rgb8(9999, 1)
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        assert!(prepare(bytes.get_ref()).is_err());
    }
}
