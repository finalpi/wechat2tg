export class FormatUtils{
    public static NAME_REGEXP = new RegExp(/#\[(.*?)\]/, 'g')

    // eslint-disable-next-line @typescript-eslint/no-empty-function
    private constructor() {

    }

    static escapeHtml(value: string): string {
        return value.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
            .replaceAll('"', '&quot;').replaceAll('\'', '&#39;')
    }

    static transformTitleStr(inputString: string, alias: string, name: string, topic: string, memberName?: string): string {
        const alias_first = alias || name || topic
        const member_name = memberName || name
        const wechat_name = alias || memberName || name || topic
        const member_tag = member_name && member_name !== alias_first ? member_name : ''
        inputString = inputString.replace(this.NAME_REGEXP, (match, p1) => {
            if (p1.includes('wechat_name')) {
                return wechat_name ? p1.replaceAll('wechat_name', () => wechat_name) : ''
            } else if (p1.includes('member_tag')) {
                return member_tag ? p1.replaceAll('member_tag', () => member_tag) : ''
            } else if (p1.includes('member_name')) {
                return member_name ? p1.replaceAll('member_name', () => member_name) : ''
            } else if (p1.includes('alias_first')) {
                return alias_first ? p1.replaceAll('alias_first', () => alias_first) : ''
            } else if (p1.includes('alias')) {
                return alias ? p1.replaceAll('alias', () => alias) : ''
            } else if (p1.includes('name')) {
                return name ? p1.replaceAll('name', () => name) : ''
            } else if (p1.includes('topic')) {
                return topic ? p1.replaceAll('topic', () => topic) : ''
            } else {
                return match
            }
        })

        return inputString
    }

    static transformIdentityBodyStr(inputString: string, identity: string, body: string, memberName = ''): string {
        if (!identity) {
            inputString = inputString.replace(/#\[[^\]]*identity[^\]]*\]#\[br\]/g, '')
        }
        inputString = inputString.replace(this.NAME_REGEXP, (match, p1) => {
            if (p1.includes('member_name')) {
                return memberName ? p1.replaceAll('member_name', () => this.escapeHtml(memberName)) : ''
            } else if (p1.includes('identity')) {
                return identity ? p1.replaceAll('identity', () => identity) : ''
            } else if (p1.includes('body')) {
                return body ? p1.replaceAll('body', () => body) : ''
            } else if (p1.includes('br')) {
                return p1.replaceAll('br', () => '\n')
            } else {
                return match
            }
        })

        return inputString
    }

}