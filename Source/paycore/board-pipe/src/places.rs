//! Canonical listing place spellings shared by the composer and the transport.

pub fn has_wallet_reference(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "grin1",
        "npub1",
        "glaux2:",
        "glaux3:",
        "glaux4:",
        "glaux5:",
        "grinsight:contact?",
        "nsec1",
    ]
    .iter()
    .any(|candidate| text.contains(candidate))
}

pub fn valid_listing_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.chars().count() <= 32
        && tag
            .chars()
            .all(|c| c == '-' || c == '_' || c.is_numeric() || (c.is_alphabetic() && !c.is_uppercase()))
        && !has_wallet_reference(tag)
}

/// The languages of [`Place::names`], in that order.
pub const LANGUAGES: [&str; 9] = ["en", "ru", "de", "fr", "ja", "ko", "zh", "tr", "es"];

/// A listed place: one tag, its name in each of [`LANGUAGES`], and other
/// spellings that mean it (local names, short forms).
pub struct Place {
    pub slug: &'static str,
    pub names: [&'static str; 9],
    pub also: &'static [&'static str],
}

/// 0.5.2: countries and the cities listings most often name. A name in any
/// language, or another spelling, gives the same tag, so a listing written
/// in one language is found by a search in another.
pub const PLACES: &[Place] = &[
    Place { slug: "russia", names: ["Russia", "Россия", "Russland", "Russie", "ロシア", "러시아", "俄罗斯", "Rusya", "Rusia"], also: &[] },
    Place { slug: "ukraine", names: ["Ukraine", "Украина", "Ukraine", "Ukraine", "ウクライナ", "우크라이나", "乌克兰", "Ukrayna", "Ucrania"], also: &["Україна"] },
    Place { slug: "belarus", names: ["Belarus", "Беларусь", "Belarus", "Biélorussie", "ベラルーシ", "벨라루스", "白俄罗斯", "Belarus", "Bielorrusia"], also: &["Белоруссия"] },
    Place { slug: "kazakhstan", names: ["Kazakhstan", "Казахстан", "Kasachstan", "Kazakhstan", "カザフスタン", "카자흐스탄", "哈萨克斯坦", "Kazakistan", "Kazajistán"], also: &["Қазақстан"] },
    Place { slug: "uzbekistan", names: ["Uzbekistan", "Узбекистан", "Usbekistan", "Ouzbékistan", "ウズベキスタン", "우즈베키스탄", "乌兹别克斯坦", "Özbekistan", "Uzbekistán"], also: &[] },
    Place { slug: "kyrgyzstan", names: ["Kyrgyzstan", "Киргизия", "Kirgisistan", "Kirghizistan", "キルギス", "키르기스스탄", "吉尔吉斯斯坦", "Kırgızistan", "Kirguistán"], also: &["Кыргызстан"] },
    Place { slug: "tajikistan", names: ["Tajikistan", "Таджикистан", "Tadschikistan", "Tadjikistan", "タジキスタン", "타지키스탄", "塔吉克斯坦", "Tacikistan", "Tayikistán"], also: &[] },
    Place { slug: "armenia", names: ["Armenia", "Армения", "Armenien", "Arménie", "アルメニア", "아르메니아", "亚美尼亚", "Ermenistan", "Armenia"], also: &[] },
    Place { slug: "georgia", names: ["Georgia", "Грузия", "Georgien", "Géorgie", "ジョージア", "조지아", "格鲁吉亚", "Gürcistan", "Georgia"], also: &["Sakartvelo"] },
    Place { slug: "azerbaijan", names: ["Azerbaijan", "Азербайджан", "Aserbaidschan", "Azerbaïdjan", "アゼルバイジャン", "아제르바이잔", "阿塞拜疆", "Azerbaycan", "Azerbaiyán"], also: &[] },
    Place { slug: "moldova", names: ["Moldova", "Молдова", "Moldau", "Moldavie", "モルドバ", "몰도바", "摩尔多瓦", "Moldova", "Moldavia"], also: &["Молдавия"] },
    Place { slug: "estonia", names: ["Estonia", "Эстония", "Estland", "Estonie", "エストニア", "에스토니아", "爱沙尼亚", "Estonya", "Estonia"], also: &[] },
    Place { slug: "latvia", names: ["Latvia", "Латвия", "Lettland", "Lettonie", "ラトビア", "라트비아", "拉脱维亚", "Letonya", "Letonia"], also: &[] },
    Place { slug: "lithuania", names: ["Lithuania", "Литва", "Litauen", "Lituanie", "リトアニア", "리투아니아", "立陶宛", "Litvanya", "Lituania"], also: &[] },
    Place { slug: "poland", names: ["Poland", "Польша", "Polen", "Pologne", "ポーランド", "폴란드", "波兰", "Polonya", "Polonia"], also: &["Polska"] },
    Place { slug: "czechia", names: ["Czechia", "Чехия", "Tschechien", "Tchéquie", "チェコ", "체코", "捷克", "Çekya", "Chequia"], also: &["Czech Republic"] },
    Place { slug: "slovakia", names: ["Slovakia", "Словакия", "Slowakei", "Slovaquie", "スロバキア", "슬로바키아", "斯洛伐克", "Slovakya", "Eslovaquia"], also: &[] },
    Place { slug: "hungary", names: ["Hungary", "Венгрия", "Ungarn", "Hongrie", "ハンガリー", "헝가리", "匈牙利", "Macaristan", "Hungría"], also: &[] },
    Place { slug: "romania", names: ["Romania", "Румыния", "Rumänien", "Roumanie", "ルーマニア", "루마니아", "罗马尼亚", "Romanya", "Rumanía"], also: &[] },
    Place { slug: "bulgaria", names: ["Bulgaria", "Болгария", "Bulgarien", "Bulgarie", "ブルガリア", "불가리아", "保加利亚", "Bulgaristan", "Bulgaria"], also: &[] },
    Place { slug: "serbia", names: ["Serbia", "Сербия", "Serbien", "Serbie", "セルビア", "세르비아", "塞尔维亚", "Sırbistan", "Serbia"], also: &["Србија"] },
    Place { slug: "croatia", names: ["Croatia", "Хорватия", "Kroatien", "Croatie", "クロアチア", "크로아티아", "克罗地亚", "Hırvatistan", "Croacia"], also: &["Hrvatska"] },
    Place { slug: "slovenia", names: ["Slovenia", "Словения", "Slowenien", "Slovénie", "スロベニア", "슬로베니아", "斯洛文尼亚", "Slovenya", "Eslovenia"], also: &[] },
    Place { slug: "montenegro", names: ["Montenegro", "Черногория", "Montenegro", "Monténégro", "モンテネグロ", "몬테네그로", "黑山", "Karadağ", "Montenegro"], also: &[] },
    Place { slug: "greece", names: ["Greece", "Греция", "Griechenland", "Grèce", "ギリシャ", "그리스", "希腊", "Yunanistan", "Grecia"], also: &[] },
    Place { slug: "cyprus", names: ["Cyprus", "Кипр", "Zypern", "Chypre", "キプロス", "키프로스", "塞浦路斯", "Kıbrıs", "Chipre"], also: &[] },
    Place { slug: "turkey", names: ["Turkey", "Турция", "Türkei", "Turquie", "トルコ", "튀르키예", "土耳其", "Türkiye", "Turquía"], also: &["Türkiye", "터키"] },
    Place { slug: "germany", names: ["Germany", "Германия", "Deutschland", "Allemagne", "ドイツ", "독일", "德国", "Almanya", "Alemania"], also: &[] },
    Place { slug: "france", names: ["France", "Франция", "Frankreich", "France", "フランス", "프랑스", "法国", "Fransa", "Francia"], also: &[] },
    Place { slug: "austria", names: ["Austria", "Австрия", "Österreich", "Autriche", "オーストリア", "오스트리아", "奥地利", "Avusturya", "Austria"], also: &[] },
    Place { slug: "switzerland", names: ["Switzerland", "Швейцария", "Schweiz", "Suisse", "スイス", "스위스", "瑞士", "İsviçre", "Suiza"], also: &[] },
    Place { slug: "italy", names: ["Italy", "Италия", "Italien", "Italie", "イタリア", "이탈리아", "意大利", "İtalya", "Italia"], also: &["Italia"] },
    Place { slug: "spain", names: ["Spain", "Испания", "Spanien", "Espagne", "スペイン", "스페인", "西班牙", "İspanya", "España"], also: &["España"] },
    Place { slug: "portugal", names: ["Portugal", "Португалия", "Portugal", "Portugal", "ポルトガル", "포르투갈", "葡萄牙", "Portekiz", "Portugal"], also: &[] },
    Place { slug: "netherlands", names: ["Netherlands", "Нидерланды", "Niederlande", "Pays-Bas", "オランダ", "네덜란드", "荷兰", "Hollanda", "Países Bajos"], also: &["Голландия", "Holland"] },
    Place { slug: "belgium", names: ["Belgium", "Бельгия", "Belgien", "Belgique", "ベルギー", "벨기에", "比利时", "Belçika", "Bélgica"], also: &[] },
    Place { slug: "united-kingdom", names: ["United Kingdom", "Великобритания", "Vereinigtes Königreich", "Royaume-Uni", "イギリス", "영국", "英国", "Birleşik Krallık", "Reino Unido"], also: &["UK", "Britain", "Great Britain", "Англия", "England"] },
    Place { slug: "ireland", names: ["Ireland", "Ирландия", "Irland", "Irlande", "アイルランド", "아일랜드", "爱尔兰", "İrlanda", "Irlanda"], also: &[] },
    Place { slug: "denmark", names: ["Denmark", "Дания", "Dänemark", "Danemark", "デンマーク", "덴마크", "丹麦", "Danimarka", "Dinamarca"], also: &[] },
    Place { slug: "sweden", names: ["Sweden", "Швеция", "Schweden", "Suède", "スウェーデン", "스웨덴", "瑞典", "İsveç", "Suecia"], also: &[] },
    Place { slug: "norway", names: ["Norway", "Норвегия", "Norwegen", "Norvège", "ノルウェー", "노르웨이", "挪威", "Norveç", "Noruega"], also: &[] },
    Place { slug: "finland", names: ["Finland", "Финляндия", "Finnland", "Finlande", "フィンランド", "핀란드", "芬兰", "Finlandiya", "Finlandia"], also: &["Suomi"] },
    Place { slug: "israel", names: ["Israel", "Израиль", "Israel", "Israël", "イスラエル", "이스라엘", "以色列", "İsrail", "Israel"], also: &[] },
    Place { slug: "united-arab-emirates", names: ["United Arab Emirates", "ОАЭ", "Vereinigte Arabische Emirate", "Émirats arabes unis", "アラブ首長国連邦", "아랍에미리트", "阿联酋", "Birleşik Arap Emirlikleri", "Emiratos Árabes Unidos"], also: &["UAE", "Объединённые Арабские Эмираты", "Эмираты"] },
    Place { slug: "saudi-arabia", names: ["Saudi Arabia", "Саудовская Аравия", "Saudi-Arabien", "Arabie saoudite", "サウジアラビア", "사우디아라비아", "沙特阿拉伯", "Suudi Arabistan", "Arabia Saudí"], also: &[] },
    Place { slug: "egypt", names: ["Egypt", "Египет", "Ägypten", "Égypte", "エジプト", "이집트", "埃及", "Mısır", "Egipto"], also: &[] },
    Place { slug: "morocco", names: ["Morocco", "Марокко", "Marokko", "Maroc", "モロッコ", "모로코", "摩洛哥", "Fas", "Marruecos"], also: &[] },
    Place { slug: "south-africa", names: ["South Africa", "ЮАР", "Südafrika", "Afrique du Sud", "南アフリカ", "남아프리카 공화국", "南非", "Güney Afrika", "Sudáfrica"], also: &["Южная Африка"] },
    Place { slug: "nigeria", names: ["Nigeria", "Нигерия", "Nigeria", "Nigeria", "ナイジェリア", "나이지리아", "尼日利亚", "Nijerya", "Nigeria"], also: &[] },
    Place { slug: "kenya", names: ["Kenya", "Кения", "Kenia", "Kenya", "ケニア", "케냐", "肯尼亚", "Kenya", "Kenia"], also: &[] },
    Place { slug: "india", names: ["India", "Индия", "Indien", "Inde", "インド", "인도", "印度", "Hindistan", "India"], also: &[] },
    Place { slug: "pakistan", names: ["Pakistan", "Пакистан", "Pakistan", "Pakistan", "パキスタン", "파키스탄", "巴基斯坦", "Pakistan", "Pakistán"], also: &[] },
    Place { slug: "sri-lanka", names: ["Sri Lanka", "Шри-Ланка", "Sri Lanka", "Sri Lanka", "スリランカ", "스리랑카", "斯里兰卡", "Sri Lanka", "Sri Lanka"], also: &[] },
    Place { slug: "nepal", names: ["Nepal", "Непал", "Nepal", "Népal", "ネパール", "네팔", "尼泊尔", "Nepal", "Nepal"], also: &[] },
    Place { slug: "china", names: ["China", "Китай", "China", "Chine", "中国", "중국", "中国", "Çin", "China"], also: &[] },
    Place { slug: "japan", names: ["Japan", "Япония", "Japan", "Japon", "日本", "일본", "日本", "Japonya", "Japón"], also: &[] },
    Place { slug: "south-korea", names: ["South Korea", "Южная Корея", "Südkorea", "Corée du Sud", "韓国", "대한민국", "韩国", "Güney Kore", "Corea del Sur"], also: &["Korea", "Корея", "한국"] },
    Place { slug: "taiwan", names: ["Taiwan", "Тайвань", "Taiwan", "Taïwan", "台湾", "대만", "台湾", "Tayvan", "Taiwán"], also: &[] },
    Place { slug: "hong-kong", names: ["Hong Kong", "Гонконг", "Hongkong", "Hong Kong", "香港", "홍콩", "香港", "Hong Kong", "Hong Kong"], also: &[] },
    Place { slug: "singapore", names: ["Singapore", "Сингапур", "Singapur", "Singapour", "シンガポール", "싱가포르", "新加坡", "Singapur", "Singapur"], also: &[] },
    Place { slug: "malaysia", names: ["Malaysia", "Малайзия", "Malaysia", "Malaisie", "マレーシア", "말레이시아", "马来西亚", "Malezya", "Malasia"], also: &[] },
    Place { slug: "indonesia", names: ["Indonesia", "Индонезия", "Indonesien", "Indonésie", "インドネシア", "인도네시아", "印度尼西亚", "Endonezya", "Indonesia"], also: &[] },
    Place { slug: "philippines", names: ["Philippines", "Филиппины", "Philippinen", "Philippines", "フィリピン", "필리핀", "菲律宾", "Filipinler", "Filipinas"], also: &[] },
    Place { slug: "vietnam", names: ["Vietnam", "Вьетнам", "Vietnam", "Viêt Nam", "ベトナム", "베트남", "越南", "Vietnam", "Vietnam"], also: &["Viet Nam"] },
    Place { slug: "thailand", names: ["Thailand", "Таиланд", "Thailand", "Thaïlande", "タイ", "태국", "泰国", "Tayland", "Tailandia"], also: &["Тайланд", "ประเทศไทย"] },
    Place { slug: "cambodia", names: ["Cambodia", "Камбоджа", "Kambodscha", "Cambodge", "カンボジア", "캄보디아", "柬埔寨", "Kamboçya", "Camboya"], also: &[] },
    Place { slug: "laos", names: ["Laos", "Лаос", "Laos", "Laos", "ラオス", "라오스", "老挝", "Laos", "Laos"], also: &[] },
    Place { slug: "myanmar", names: ["Myanmar", "Мьянма", "Myanmar", "Birmanie", "ミャンマー", "미얀마", "缅甸", "Myanmar", "Birmania"], also: &["Burma"] },
    Place { slug: "mongolia", names: ["Mongolia", "Монголия", "Mongolei", "Mongolie", "モンゴル", "몽골", "蒙古", "Moğolistan", "Mongolia"], also: &[] },
    Place { slug: "australia", names: ["Australia", "Австралия", "Australien", "Australie", "オーストラリア", "오스트레일리아", "澳大利亚", "Avustralya", "Australia"], also: &["호주"] },
    Place { slug: "new-zealand", names: ["New Zealand", "Новая Зеландия", "Neuseeland", "Nouvelle-Zélande", "ニュージーランド", "뉴질랜드", "新西兰", "Yeni Zelanda", "Nueva Zelanda"], also: &[] },
    Place { slug: "united-states", names: ["United States", "США", "Vereinigte Staaten", "États-Unis", "アメリカ", "미국", "美国", "Amerika Birleşik Devletleri", "Estados Unidos"], also: &["USA", "US", "America", "Соединённые Штаты", "アメリカ合衆国"] },
    Place { slug: "canada", names: ["Canada", "Канада", "Kanada", "Canada", "カナダ", "캐나다", "加拿大", "Kanada", "Canadá"], also: &[] },
    Place { slug: "mexico", names: ["Mexico", "Мексика", "Mexiko", "Mexique", "メキシコ", "멕시코", "墨西哥", "Meksika", "México"], also: &["México"] },
    Place { slug: "brazil", names: ["Brazil", "Бразилия", "Brasilien", "Brésil", "ブラジル", "브라질", "巴西", "Brezilya", "Brasil"], also: &["Brasil"] },
    Place { slug: "argentina", names: ["Argentina", "Аргентина", "Argentinien", "Argentine", "アルゼンチン", "아르헨티나", "阿根廷", "Arjantin", "Argentina"], also: &[] },
    Place { slug: "chile", names: ["Chile", "Чили", "Chile", "Chili", "チリ", "칠레", "智利", "Şili", "Chile"], also: &[] },
    Place { slug: "colombia", names: ["Colombia", "Колумбия", "Kolumbien", "Colombie", "コロンビア", "콜롬비아", "哥伦比亚", "Kolombiya", "Colombia"], also: &[] },
    Place { slug: "peru", names: ["Peru", "Перу", "Peru", "Pérou", "ペルー", "페루", "秘鲁", "Peru", "Perú"], also: &["Perú"] },
    Place { slug: "venezuela", names: ["Venezuela", "Венесуэла", "Venezuela", "Venezuela", "ベネズエラ", "베네수엘라", "委内瑞拉", "Venezuela", "Venezuela"], also: &[] },
    Place { slug: "el-salvador", names: ["El Salvador", "Сальвадор", "El Salvador", "Salvador", "エルサルバドル", "엘살바도르", "萨尔瓦多", "El Salvador", "El Salvador"], also: &[] },
    Place { slug: "moscow", names: ["Moscow", "Москва", "Moskau", "Moscou", "モスクワ", "모스크바", "莫斯科", "Moskova", "Moscú"], also: &[] },
    Place { slug: "saint-petersburg", names: ["Saint Petersburg", "Санкт-Петербург", "Sankt Petersburg", "Saint-Pétersbourg", "サンクトペテルブルク", "상트페테르부르크", "圣彼得堡", "Sankt-Peterburg", "San Petersburgo"], also: &["St. Petersburg", "Петербург", "Питер", "СПб"] },
    Place { slug: "kyiv", names: ["Kyiv", "Киев", "Kiew", "Kyiv", "キーウ", "키이우", "基辅", "Kiev", "Kiev"], also: &["Kiev", "Київ"] },
    Place { slug: "minsk", names: ["Minsk", "Минск", "Minsk", "Minsk", "ミンスク", "민스크", "明斯克", "Minsk", "Minsk"], also: &[] },
    Place { slug: "almaty", names: ["Almaty", "Алматы", "Almaty", "Almaty", "アルマトイ", "알마티", "阿拉木图", "Almatı", "Almatý"], also: &["Алма-Ата"] },
    Place { slug: "tbilisi", names: ["Tbilisi", "Тбилиси", "Tiflis", "Tbilissi", "トビリシ", "트빌리시", "第比利斯", "Tiflis", "Tiflis"], also: &[] },
    Place { slug: "yerevan", names: ["Yerevan", "Ереван", "Jerewan", "Erevan", "エレバン", "예레반", "埃里温", "Erivan", "Ereván"], also: &[] },
    Place { slug: "istanbul", names: ["Istanbul", "Стамбул", "Istanbul", "Istanbul", "イスタンブール", "이스탄불", "伊斯坦布尔", "İstanbul", "Estambul"], also: &["İstanbul"] },
    Place { slug: "dubai", names: ["Dubai", "Дубай", "Dubai", "Dubaï", "ドバイ", "두바이", "迪拜", "Dubai", "Dubái"], also: &[] },
    Place { slug: "london", names: ["London", "Лондон", "London", "Londres", "ロンドン", "런던", "伦敦", "Londra", "Londres"], also: &[] },
    Place { slug: "paris", names: ["Paris", "Париж", "Paris", "Paris", "パリ", "파리", "巴黎", "Paris", "París"], also: &[] },
    Place { slug: "berlin", names: ["Berlin", "Берлин", "Berlin", "Berlin", "ベルリン", "베를린", "柏林", "Berlin", "Berlín"], also: &[] },
    Place { slug: "warsaw", names: ["Warsaw", "Варшава", "Warschau", "Varsovie", "ワルシャワ", "바르샤바", "华沙", "Varşova", "Varsovia"], also: &["Warszawa"] },
    Place { slug: "prague", names: ["Prague", "Прага", "Prag", "Prague", "プラハ", "프라하", "布拉格", "Prag", "Praga"], also: &["Praha"] },
    Place { slug: "vienna", names: ["Vienna", "Вена", "Wien", "Vienne", "ウィーン", "빈", "维也纳", "Viyana", "Viena"], also: &[] },
    Place { slug: "amsterdam", names: ["Amsterdam", "Амстердам", "Amsterdam", "Amsterdam", "アムステルダム", "암스테르담", "阿姆斯特丹", "Amsterdam", "Ámsterdam"], also: &[] },
    Place { slug: "madrid", names: ["Madrid", "Мадрид", "Madrid", "Madrid", "マドリード", "마드리드", "马德里", "Madrid", "Madrid"], also: &[] },
    Place { slug: "barcelona", names: ["Barcelona", "Барселона", "Barcelona", "Barcelone", "バルセロナ", "바르셀로나", "巴塞罗那", "Barselona", "Barcelona"], also: &[] },
    Place { slug: "lisbon", names: ["Lisbon", "Лиссабон", "Lissabon", "Lisbonne", "リスボン", "리스본", "里斯本", "Lizbon", "Lisboa"], also: &["Lisboa"] },
    Place { slug: "rome", names: ["Rome", "Рим", "Rom", "Rome", "ローマ", "로마", "罗马", "Roma", "Roma"], also: &["Roma"] },
    Place { slug: "belgrade", names: ["Belgrade", "Белград", "Belgrad", "Belgrade", "ベオグラード", "베오그라드", "贝尔格莱德", "Belgrad", "Belgrado"], also: &["Београд"] },
    Place { slug: "new-york", names: ["New York", "Нью-Йорк", "New York", "New York", "ニューヨーク", "뉴욕", "纽约", "New York", "Nueva York"], also: &["NYC"] },
    Place { slug: "san-francisco", names: ["San Francisco", "Сан-Франциско", "San Francisco", "San Francisco", "サンフランシスコ", "샌프란시스코", "旧金山", "San Francisco", "San Francisco"], also: &[] },
    Place { slug: "toronto", names: ["Toronto", "Торонто", "Toronto", "Toronto", "トロント", "토론토", "多伦多", "Toronto", "Toronto"], also: &[] },
    Place { slug: "tokyo", names: ["Tokyo", "Токио", "Tokio", "Tokyo", "東京", "도쿄", "东京", "Tokyo", "Tokio"], also: &[] },
    Place { slug: "osaka", names: ["Osaka", "Осака", "Osaka", "Osaka", "大阪", "오사카", "大阪", "Osaka", "Osaka"], also: &[] },
    Place { slug: "seoul", names: ["Seoul", "Сеул", "Seoul", "Séoul", "ソウル", "서울", "首尔", "Seul", "Seúl"], also: &[] },
    Place { slug: "beijing", names: ["Beijing", "Пекин", "Peking", "Pékin", "北京", "베이징", "北京", "Pekin", "Pekín"], also: &[] },
    Place { slug: "shanghai", names: ["Shanghai", "Шанхай", "Shanghai", "Shanghai", "上海", "상하이", "上海", "Şanghay", "Shanghái"], also: &[] },
    Place { slug: "bangkok", names: ["Bangkok", "Бангкок", "Bangkok", "Bangkok", "バンコク", "방콕", "曼谷", "Bangkok", "Bangkok"], also: &["กรุงเทพ", "กรุงเทพฯ"] },
    Place { slug: "phuket", names: ["Phuket", "Пхукет", "Phuket", "Phuket", "プーケット", "푸껫", "普吉岛", "Phuket", "Phuket"], also: &["ภูเก็ต"] },
    Place { slug: "pattaya", names: ["Pattaya", "Паттайя", "Pattaya", "Pattaya", "パタヤ", "파타야", "芭堤雅", "Pattaya", "Pattaya"], also: &["Паттайа", "พัทยา"] },
    Place { slug: "chiang-mai", names: ["Chiang Mai", "Чиангмай", "Chiang Mai", "Chiang Mai", "チェンマイ", "치앙마이", "清迈", "Chiang Mai", "Chiang Mai"], also: &["Чианг Май", "เชียงใหม่"] },
    Place { slug: "bali", names: ["Bali", "Бали", "Bali", "Bali", "バリ島", "발리", "巴厘岛", "Bali", "Bali"], also: &[] },
    Place { slug: "ho-chi-minh-city", names: ["Ho Chi Minh City", "Хошимин", "Ho-Chi-Minh-Stadt", "Hô Chi Minh-Ville", "ホーチミン", "호찌민", "胡志明市", "Ho Chi Minh Kenti", "Ciudad Ho Chi Minh"], also: &["Saigon", "Сайгон"] },
    Place { slug: "kuala-lumpur", names: ["Kuala Lumpur", "Куала-Лумпур", "Kuala Lumpur", "Kuala Lumpur", "クアラルンプール", "쿠알라룸푸르", "吉隆坡", "Kuala Lumpur", "Kuala Lumpur"], also: &[] },

];

/// Lower case for comparing what people type: the Turkish İ and ı are an
/// ordinary i. Unicode turns İ into two characters, and the second one
/// neither matches a typed i nor is allowed in a tag.
pub fn lower(text: &str) -> String {
    text.trim().replace(['İ', 'ı'], "i").to_lowercase()
}

/// How names are compared: case, "ё", hyphens, dots and extra spaces do
/// not count.
fn normal(text: &str) -> String {
    let lower = lower(text).replace('ё', "е");
    let spaced: String = lower.chars().map(|c| if matches!(c, '-' | '.' | ',' | '_') { ' ' } else { c }).collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn index() -> &'static std::collections::HashMap<String, &'static str> {
    static INDEX: std::sync::OnceLock<std::collections::HashMap<String, &'static str>> = std::sync::OnceLock::new();
    INDEX.get_or_init(|| {
        let mut map = std::collections::HashMap::new();
        for place in PLACES {
            for name in place.names.iter().chain(place.also).chain(std::iter::once(&place.slug)) {
                map.entry(normal(name)).or_insert(place.slug);
            }
        }
        map
    })
}

pub fn location_tag(location: &str) -> Option<String> {
    if let Some(slug) = index().get(&normal(location)) {
        return Some((*slug).to_owned());
    }
    let lower = lower(location);
    valid_listing_tag(&lower).then_some(lower)
}

/// The listed places whose name or another spelling begins with what is
/// typed (or has a word that does), named in `language`; at most `limit`,
/// those named so in `language` first. A place already typed out in full
/// is not suggested again.
pub fn place_suggestions(language: &str, typed: &str, limit: usize) -> Vec<&'static str> {
    let typed = normal(typed);
    if typed.is_empty() {
        return Vec::new();
    }
    let column = LANGUAGES.iter().position(|code| *code == language).unwrap_or(0);
    let begins = |name: &str| {
        let name = normal(name);
        name.starts_with(&typed) || name.split(' ').any(|word| word.starts_with(&typed))
    };
    let shown = |place: &Place| place.names.get(column).copied().unwrap_or(place.names[0]);
    let mut own = Vec::new();
    let mut other = Vec::new();
    for place in PLACES {
        let name = shown(place);
        if normal(name) == typed {
            continue;
        }
        if begins(name) {
            own.push(name);
        } else if place.names.iter().chain(place.also).any(|n| begins(n)) {
            other.push(name);
        }
    }
    own.extend(other);
    own.dedup();
    own.truncate(limit);
    own
}

#[cfg(test)]
mod tests {
    use super::{location_tag, normal, place_suggestions, PLACES};

    #[test]
    fn aliases_and_free_tags_use_the_same_rule_in_ui_and_transport() {
        for spelling in ["Бангкок", "Bangkok", "กรุงเทพ"] {
            assert_eq!(location_tag(spelling).as_deref(), Some("bangkok"));
        }
        assert_eq!(location_tag(" My-Place ").as_deref(), Some("my-place"));
        assert_eq!(location_tag("two words"), None);
        // letters that know no case are letters too
        for spelling in ["中古", "중고", "横浜市民"] {
            assert_eq!(location_tag(spelling).as_deref(), Some(spelling));
        }
        assert!(super::valid_listing_tag("кофе") && !super::valid_listing_tag("Кофе"));
        // the letters İ and ı of Turkish are the same place as i
        for spelling in ["İstanbul", "istanbul", "ISTANBUL", "ıstanbul"] {
            assert_eq!(location_tag(spelling).as_deref(), Some("istanbul"));
        }
        assert_eq!(location_tag("İzmir").as_deref(), Some("izmir"));
        assert_eq!(place_suggestions("tr", "ist", 6), vec!["İstanbul"]);
        assert_eq!(location_tag("grin1abc"), None);
    }

    #[test]
    fn every_spelling_names_one_place_only() {
        let mut seen = std::collections::HashMap::new();
        for place in PLACES {
            for name in place.names.iter().chain(place.also) {
                if let Some(other) = seen.insert(normal(name), place.slug) {
                    assert_eq!(other, place.slug, "{name} names two places");
                }
            }
            assert_eq!(location_tag(place.slug).as_deref(), Some(place.slug));
        }
        assert!(PLACES.len() >= 100);
    }

    #[test]
    fn names_in_other_languages_give_the_same_tag() {
        for spelling in ["США", "United States", "États-Unis", "미국", "usa"] {
            assert_eq!(location_tag(spelling).as_deref(), Some("united-states"));
        }
        for spelling in ["Санкт-Петербург", "санкт петербург", "Saint-Pétersbourg", "Питер"] {
            assert_eq!(location_tag(spelling).as_deref(), Some("saint-petersburg"));
        }
        assert_eq!(location_tag("Тайланд").as_deref(), Some("thailand"));
        assert_eq!(location_tag("Ukraine").as_deref(), Some("ukraine"), "what older versions made of it");
    }

    #[test]
    fn suggestions_come_in_the_language_of_the_window() {
        assert_eq!(place_suggestions("ru", "Бан", 6), vec!["Бангкок"]);
        assert_eq!(place_suggestions("ru", "Bangk", 6), vec!["Бангкок"], "typed in another language");
        assert!(place_suggestions("en", "new", 6).contains(&"New York"));
        assert!(place_suggestions("en", "new", 6).contains(&"New Zealand"));
        assert!(place_suggestions("de", "", 6).is_empty());
        assert!(place_suggestions("ru", "Бангкок", 6).is_empty(), "nothing more to suggest");
        assert_eq!(place_suggestions("ru", "а", 3).len(), 3);
    }
}
