import sharp from 'sharp'
import {loadAvatar} from '../webui/avatars'
import {largeGroupAvatarURL} from './GroupAvatar'

export const DETAIL_AVATAR_SIZE = 256
export const DETAIL_BANNER_WIDTH = 720
export const DETAIL_BANNER_HEIGHT = 240
const BANNER_AVATAR_DIAMETER = 144
const BANNER_RING_RADIUS = 78

/** Render a compact square portrait for Telegram sendPhoto detail cards (no
 * circular white-matte cutout that causes pillarboxed sidebars). */
export async function renderDirectoryAvatar(image: Buffer): Promise<Buffer> {
    const size = DETAIL_AVATAR_SIZE
    return sharp(image, {limitInputPixels: 4000000})
        .rotate()
        .resize(size, size, {fit: 'cover'})
        .flatten({background: '#ffffff'})
        .jpeg({quality: 92, mozjpeg: true})
        .toBuffer()
}

/**
 * Render a 3:1 (720x240) editorial Profile Header Banner for Bot API 10.1+
 * `sendRichMessage` cards: soft gaussian-blurred lightened backdrop harmonized
 * with the real avatar's colors + crisp circular white-ringed portrait centered,
 * avoiding Telegram's square-photo letterboxing inside wide Rich cards.
 */
export async function renderDirectoryProfileBanner(image: Buffer): Promise<Buffer> {
    const w = DETAIL_BANNER_WIDTH
    const h = DETAIL_BANNER_HEIGHT
    const d = BANNER_AVATAR_DIAMETER
    const r = d / 2

    const blurredBackdrop = await sharp(image, {limitInputPixels: 4000000})
        .rotate()
        .resize(w, h, {fit: 'cover'})
        .blur(28)
        .modulate({brightness: 1.15, saturation: 0.55})
        .flatten({background: '#eaf0f4'})
        .png()
        .toBuffer()

    const frostAndRingSvg = Buffer.from(
        `<svg width="${w}" height="${h}" xmlns="http://www.w3.org/2000/svg">` +
        `<rect width="${w}" height="${h}" fill="rgba(255,255,255,0.48)"/>` +
        `<circle cx="${w / 2}" cy="${h / 2}" r="${BANNER_RING_RADIUS}" fill="rgba(255,255,255,0.96)"/>` +
        `</svg>`,
    )

    const circleMask = Buffer.from(
        `<svg width="${d}" height="${d}" xmlns="http://www.w3.org/2000/svg"><circle cx="${r}" cy="${r}" r="${r}" fill="#fff"/></svg>`,
    )
    const circularPortrait = await sharp(image, {limitInputPixels: 4000000})
        .rotate()
        .resize(d, d, {fit: 'cover'})
        .ensureAlpha()
        .composite([{input: circleMask, blend: 'dest-in'}])
        .png()
        .toBuffer()

    return sharp(blurredBackdrop)
        .composite([
            {input: frostAndRingSvg, left: 0, top: 0},
            {input: circularPortrait, left: Math.round(w / 2 - r), top: Math.round(h / 2 - r)},
        ])
        .flatten({background: '#ffffff'})
        .jpeg({quality: 92, mozjpeg: true})
        .toBuffer()
}

async function fetchDirectoryAvatarBytes(url: string): Promise<Buffer> {
    // Prefer WeChat's original /0 HD avatar URL when available, falling back to
    // the original URL if the CDN does not serve /0 for that asset.
    const hdUrl = largeGroupAvatarURL(url)
    if (hdUrl !== url) {
        try {
            return await loadAvatar(hdUrl)
        } catch {
            // Fall through to the original URL.
        }
    }
    // Reuse the bounded, CDN-allowlisted avatar loader; never publish raw URLs.
    return loadAvatar(url)
}

export async function createDirectoryAvatar(url: string): Promise<Buffer> {
    const raw = await fetchDirectoryAvatarBytes(url)
    return renderDirectoryAvatar(raw)
}

export async function createDirectoryAvatars(url: string): Promise<{photo: Buffer; banner: Buffer}> {
    const raw = await fetchDirectoryAvatarBytes(url)
    const [photo, banner] = await Promise.all([
        renderDirectoryAvatar(raw),
        renderDirectoryProfileBanner(raw),
    ])
    return {photo, banner}
}