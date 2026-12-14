use std::io::Cursor;

use axum::extract::{DefaultBodyLimit, Multipart};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::IntoResponse;
use catalog::showcase::{self, Kind};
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
        .route("/staff/products/{id}/photos/{kind}/remove", post(remove))
        .route("/staff/products/{id}/photos/{kind}/{size}", get(view))
}

struct Photos {
    small: Vec<u8>,
    large: Vec<u8>,
}

fn jpeg(photo: &DynamicImage) -> Result<Vec<u8>, ()> {
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 85)
        .encode_image(&photo.to_rgb8())
        .map_err(|_| ())?;
    Ok(bytes)
}

fn prepare(bytes: &[u8]) -> Result<Photos, ()> {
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
    let large = jpeg(&image)?;
    let small = if image.width().max(image.height()) > 640 {
        jpeg(&image.thumbnail(640, 640))?
    } else {
        large.clone()
    };
    Ok(Photos { small, large })
}

async fn read(mut multipart: Multipart, kind: Kind) -> Result<Photos, ()> {
    let field = multipart.next_field().await.map_err(|_| ())?.ok_or(())?;
    if field.name() != Some(kind.slug()) {
        return Err(());
    }
    let bytes = field.bytes().await.map_err(|_| ())?;
    if multipart.next_field().await.map_err(|_| ())?.is_some() {
        return Err(());
    }
    let permit = DECODERS.acquire().await.map_err(|_| ())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        prepare(&bytes)
    })
    .await
    .map_err(|_| ())?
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
        let path = product_path(id);
        let Ok(data) = data else {
            return Ok(redirect(&headers, format!("{path}?photo_error=1#showcase")));
        };
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|err| fail(&state, &err))?;
        showcase::save_photo(&mut conn, id, kind, &data.large, &data.small)
            .await
            .map_err(|err| catalog_error(&state, &err))?;
        Ok(redirect(&headers, format!("{path}?opgeslagen=1#showcase")))
    }
    .await;
    run.unwrap_or_else(Rejection::into_response)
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
        Ok((
            [
                (CONTENT_TYPE, "image/jpeg"),
                (CACHE_CONTROL, "private, no-store"),
            ],
            image,
        )
            .into_response())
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
        Ok(redirect(
            &headers,
            format!("{}?opgeslagen=1#showcase", product_path(id)),
        ))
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
            Ok(()) => Ok(redirect(
                &headers,
                format!("{}?opgeslagen=1#showcase", product_path(id)),
            )),
            Err(catalog::Error::Invalid(_)) => Ok(redirect(
                &headers,
                format!("{}?notes_error=1#showcase", product_path(id)),
            )),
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
    fn phone_photos_are_rotated_before_resizing_and_strip_metadata() {
        let jpeg = sample(ImageFormat::Jpeg);
        let mut rotated = jpeg[..2].to_vec();
        rotated.extend_from_slice(b"\xff\xe1\x00\x22Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0");
        rotated.extend_from_slice(&jpeg[2..]);
        let photos = prepare(&rotated).unwrap();
        for bytes in [&photos.small, &photos.large] {
            let picture = image::load_from_memory(bytes).unwrap();
            assert_eq!((picture.width(), picture.height()), (24, 48));
            assert!(!bytes.windows(4).any(|s| s == b"Exif"));
        }
    }

    #[test]
    fn photos_use_actual_format_and_limit_input_and_output_dimensions() {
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
