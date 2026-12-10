import {Telegraf} from 'telegraf'
import {LogUtils} from '../util/LogUtil'
import {FormatUtils} from '../util/FormatUtils'
import I18n from '../i18n'

// The Telegram menu and /help use the same order and localized descriptions.
const sections = {
    lookup: ['info', 'contacts', 'members'],
    bind: ['user', 'room', 'official', 'sync'],
    relay: ['message', 'blacklist', 'forward', 'revoke', 'location'],
    social: ['add', 'creategroup', 'group', 'invite', 'announce', 'quitgroup', 'remark', 'nick', 'at', 'follow', 'getqr', 'ai', 'solitaire', 'join', 'moments', 'savemoments'],
    settings: ['start', 'login', 'relogin', 'settings', 'forum', 'popout', 'fold', 'display', 'help'],
    removal: ['unbind', 'quit', 'orphans', 'logout'],
}

export default class TgCommandHelper {
    public static helpText() {
        const i18n = I18n.getInstance()
        return Object.entries(sections).map(([section, names]) => [
            i18n.t('commands.' + section), ...names.map(name => `/${name} — ${i18n.t('command.' + name)}`),
        ].join('\n')).join('\n\n')
    }

    public static helpHtml() {
        const i18n = I18n.getInstance()
        return Object.entries(sections).map(([section, names]) => [
            `<b>${FormatUtils.escapeHtml(i18n.t('commands.' + section))}</b>`,
            ...names.map(name => `/${name} — ${FormatUtils.escapeHtml(i18n.t('command.' + name))}`),
        ].join('\n')).join('\n\n')
    }

    public static setCommand(bot: Telegraf) {
        const i18n = I18n.getInstance()
        const commands = Object.values(sections).flat().map(command => ({command, description: i18n.t('command.' + command)}))
        bot.telegram.setMyCommands(commands).then(r => {
            LogUtils.debugLog().debug('set commands success %s', r)
        })
    }

    public static setCommandHandler(bot: Telegraf, ...commands: Array<{
        command: string,
        handler: (ctx: any) => void
    }>) {
        commands.forEach(c => {
            bot.command(c.command, c.handler)
        })
    }

    public static setSimpleCommandHandler(_bot: Telegraf) {
        // Legacy paging: handler removed; directory commands use DirectoryPager in-place editing.
    }
}