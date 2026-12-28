export const languages = Object.entries({AUTO:'Automatisch erkennen',DE:'Deutsch',EN:'Englisch','EN-GB':'Englisch (UK)','EN-US':'Englisch (USA)',FR:'Französisch',ES:'Spanisch',IT:'Italienisch',NL:'Niederländisch',PL:'Polnisch',PT:'Portugiesisch','PT-BR':'Portugiesisch (Brasilien)','PT-PT':'Portugiesisch (Portugal)',JA:'Japanisch',ZH:'Chinesisch',KO:'Koreanisch',RU:'Russisch',UK:'Ukrainisch',CS:'Tschechisch',DA:'Dänisch',EL:'Griechisch',FI:'Finnisch',HU:'Ungarisch',ID:'Indonesisch',NB:'Norwegisch',RO:'Rumänisch',SK:'Slowakisch',SL:'Slowenisch',SV:'Schwedisch',TR:'Türkisch',BG:'Bulgarisch',ET:'Estnisch',LT:'Litauisch',LV:'Lettisch',AR:'Arabisch'});
export const writeLanguages = ['DE','EN','EN-GB','EN-US','FR','ES','IT','PT','PT-BR','PT-PT','JA','ZH','KO'];
// Search ignores case and accents: "ingles" finds "inglés". The Turkish İ and ı count as i.
export const fold=text=>text.normalize('NFD').replace(/[\u0300-\u036f]/g,'').toLowerCase().replace(/ı/g,'i');
// autoLabel: the localized "Detect automatically" label; when given, AUTO is listed first (source side).
export function languageChoices(mode,locale,query='',autoLabel){
 const q=fold(query.trim());const names=new Intl.DisplayNames([locale],{type:'language'});
 return languages.filter(([code])=>(code==='AUTO'?Boolean(autoLabel)&&mode!=='write':mode!=='write'||writeLanguages.includes(code))).map(([code,original])=>({code,label:code==='AUTO'?autoLabel:names.of(code.toLowerCase())||original,original})).filter(item=>!q||[item.code,item.label,item.original].some(text=>fold(text).includes(q)));
}
